//! Bind both families before publishing the running state. No authenticated
//! family ever falls back to another listener or to a plaintext socket.
use crate::{rtr::Cache, STOPPED};
#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
    task::{JoinHandle, JoinSet},
    time::{interval, sleep},
};
use tokio_util::sync::CancellationToken;

const BACKLOG: i32 = 128;
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);
const CHECK_CLOCK: Duration = Duration::from_millis(100);

struct Reload {
    auth: Value,
    reply: oneshot::Sender<Result<Value, String>>,
}

pub(super) struct Listener {
    updates: mpsc::Sender<Reload>,
    task: JoinHandle<()>,
}

impl Listener {
    pub async fn wait(self) {
        let _ = self.task.await;
    }

    pub async fn reload(&self, auth: Value) -> Result<Value, String> {
        let (reply, done) = oneshot::channel();
        self.updates
            .send(Reload { auth, reply })
            .await
            .map_err(|_| STOPPED)?;
        done.await.map_err(|_| STOPPED)?
    }
}

pub(super) struct Sockets {
    v4: Option<TcpListener>,
    v6: Option<TcpListener>,
    auth: Value,
    #[cfg(target_os = "linux")]
    ao: Option<netnexus_tcp_auth::AoListener>,
}

async fn accept(listener: &Option<TcpListener>) -> std::io::Result<(TcpStream, SocketAddr)> {
    match listener {
        Some(socket) => socket.accept().await,
        None => std::future::pending().await,
    }
}

impl Sockets {
    pub fn bind(port: u16, loopback: bool, auth: Value) -> Result<Self> {
        netnexus_tcp_auth::validate(&auth)?;
        #[cfg(target_os = "linux")]
        let ao = (auth["authType"] == "tcp-ao")
            .then(|| netnexus_tcp_auth::AoListener::new(&auth))
            .transpose()?;
        let bind = |address: SocketAddr| -> Result<Option<TcpListener>> {
            let ipv6 = address.is_ipv6();
            #[cfg(target_os = "linux")]
            if ao.as_ref().is_some_and(|a| a.network().is_ipv6() != ipv6) {
                return Ok(None);
            }
            let optional = ipv6 && auth["authType"] == "none";
            let socket = match Socket::new(
                Domain::for_address(address),
                Type::STREAM,
                Some(Protocol::TCP),
            ) {
                Err(_) if optional => return Ok(None),
                result => result?,
            };
            if ipv6 {
                socket.set_only_v6(true)?;
            }
            #[cfg(unix)]
            socket.set_reuse_address(true)?;
            if auth["authType"] == "tcp-ao" {
                #[cfg(target_os = "linux")]
                ao.as_ref()
                    .context("缺少 TCP-AO 配置")?
                    .configure(&socket)?;
                #[cfg(not(target_os = "linux"))]
                anyhow::bail!("TCP-AO 需要 Linux 内核支持");
            } else if !netnexus_tcp_auth::configure(&socket, ipv6, &auth)? {
                return Ok(None);
            }
            if let Err(err) = socket.bind(&address.into()) {
                if optional && err.kind() == std::io::ErrorKind::AddrNotAvailable {
                    return Ok(None);
                }
                anyhow::bail!("RPKI 监听 {address} 失败: {err}");
            }
            socket.listen(BACKLOG)?;
            socket.set_nonblocking(true)?;
            Ok(Some(TcpListener::from_std(socket.into())?))
        };
        let v4 = if loopback {
            Ipv4Addr::LOCALHOST
        } else {
            Ipv4Addr::UNSPECIFIED
        };
        let v6 = if loopback {
            Ipv6Addr::LOCALHOST
        } else {
            Ipv6Addr::UNSPECIFIED
        };
        let v4 = bind((v4, port).into())?;
        let v6 = bind((v6, port).into())?;
        ensure!(v4.is_some() || v6.is_some(), "RPKI 未配置可用监听地址");
        let auth = if auth["authType"] == "tcp-ao" {
            json!({"authType":"tcp-ao"})
        } else {
            auth
        };
        Ok(Self {
            v4,
            v6,
            auth,
            #[cfg(target_os = "linux")]
            ao,
        })
    }

    pub fn listen(
        self,
        cache: Arc<Cache>,
        cancel: CancellationToken,
        failed: impl FnOnce(Value) + Send + 'static,
    ) -> Listener {
        let (updates, rx) = mpsc::channel(1);
        let task = tokio::spawn(async move {
            let mut sessions = JoinSet::new();
            let result = self.run(cache, &cancel, rx, &mut sessions).await;
            cancel.cancel();
            if let Err(code) = result {
                let reason = match code {
                    "TCP_AO_KEYS_EXPIRED" => "TCP-AO发送密钥已过期且没有可用的后继密钥",
                    "TCP_AO_CLOCK_ROLLBACK" => "检测到系统时间回拨",
                    "TCP_AO_CLOCK_UNAVAILABLE" => "无法读取系统时间",
                    "TCP_AO_RELOAD_FAILED" => "TCP-AO运行时密钥热更新失败且无法回滚",
                    _ => "TCP-AO密钥轮换失败",
                };
                tracing::error!(code, reason, "RPKI 服务已安全停止");
                failed(
                    json!({"running":false,"unexpected":true,"code":code,"reason":format!("{reason}，RPKI服务已安全停止")}),
                );
            }
            while sessions.join_next().await.is_some() {}
        });
        Listener { updates, task }
    }

    async fn run(
        self,
        cache: Arc<Cache>,
        cancel: &CancellationToken,
        mut updates: mpsc::Receiver<Reload>,
        sessions: &mut JoinSet<()>,
    ) -> Result<(), &'static str> {
        let mut clock = interval(CHECK_CLOCK);
        let mode = self.auth["authType"].as_str().unwrap_or("none");
        #[cfg(target_os = "linux")]
        let mut ao = self.ao;
        #[cfg(target_os = "linux")]
        let mut connections = std::collections::HashMap::new();
        loop {
            let mut reload = None;
            let mut incoming = None;
            tokio::select! {
                _ = cancel.cancelled() => break,
                Some(result) = sessions.join_next_with_id() => {
                    #[cfg(target_os="linux")]
                    connections.remove(&match &result { Ok((id,_)) => *id,Err(e) => e.id() });
                    if result.is_err() {tracing::warn!("RPKI 会话异常退出");}
                    continue;
                }
                _ = clock.tick(), if mode == "tcp-ao" => (),
                Some(update) = updates.recv() => reload = Some(update),
                result = accept(&self.v4) => incoming = Some(result),
                result = accept(&self.v6) => incoming = Some(result),
            }
            #[cfg(target_os = "linux")]
            if let Some(ao) = ao.as_mut() {
                let listener = self.v4.as_ref().or(self.v6.as_ref()).unwrap();
                ao.advance(listener, connections.values())?;
                if let Some(request) = reload {
                    let applied = ao.reload(listener, connections.values(), &request.auth)?;
                    let _ = request.reply.send(
                        applied
                            .map(|count| json!({"disconnectedConnections":count}))
                            .map_err(|e| e.to_string()),
                    );
                    continue;
                }
            }
            if let Some(Reload { auth, reply }) = reload {
                drop(auth);
                let _ = reply.send(Err("RPKI 未启用 TCP-AO".into()));
                continue;
            }
            let Some(incoming) = incoming else { continue };
            let (stream, remote) = match incoming {
                Ok(value) => value,
                Err(error) => {
                    tracing::warn!(%error,"RPKI 接收连接失败");
                    sleep(ACCEPT_BACKOFF).await;
                    continue;
                }
            };
            #[cfg(target_os = "linux")]
            if let Some(ao) = ao.as_ref() {
                let (Ok(profile), Ok(handle)) = (
                    ao.accept(&stream),
                    socket2::SockRef::from(&stream).try_clone(),
                ) else {
                    tracing::warn!(%remote,"RPKI TCP-AO 拒绝连接");
                    continue;
                };
                let task = sessions.spawn(cache.clone().serve(
                    stream,
                    mode.into(),
                    Some(profile),
                    cancel.clone(),
                ));
                connections.insert(task.id(), handle);
                continue;
            }
            let Ok(profile) = netnexus_tcp_auth::matched_profile(&stream, &self.auth) else {
                tracing::warn!(%remote,"RPKI TCP 认证拒绝连接");
                continue;
            };
            sessions.spawn(
                cache
                    .clone()
                    .serve(stream, mode.into(), profile, cancel.clone()),
            );
        }
        Ok(())
    }
}
