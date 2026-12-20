mod pool;

use self::pool::{Lease, Pool, Threads};
use crate::{ingest::Parser, number, settings, store::Database, Emit};
use anyhow::{ensure, Context, Result};
use netnexus_bmp_codec::{frame_length, HEADER_LEN};
use serde_json::{json, Value};
use socket2::{Domain, Socket, Type};
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout_at, Instant},
};

const LISTEN_BACKLOG: i32 = 128;
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);
const REFRESH_SWEEP_INTERVAL: Duration = Duration::from_secs(2);
const DRAIN_TIMEOUT: Duration = Duration::from_millis(100);
const MAX_FRAMES_PER_BATCH: usize = 128;
const AO_CLOCK_INTERVAL: Duration = Duration::from_millis(100);

type Connections = std::collections::HashMap<tokio::task::Id, (usize, Socket)>;
type Admission = (Option<Value>, Option<(usize, Socket)>);

struct Reload {
    auth: Value,
    reply: oneshot::Sender<Result<usize>>,
}

#[cfg(target_os = "linux")]
struct Profile {
    ring: netnexus_tcp_auth::AoListener,
    // Retain the previous plan only in the listener, for cross-profile rollback.
    current: Value,
}

struct Access {
    auth: Value,
    #[cfg(target_os = "linux")]
    profiles: Vec<Profile>,
}

impl Access {
    fn new(auth: Value) -> Result<Self> {
        #[cfg(target_os = "linux")]
        if auth["authType"] == "tcp-ao" {
            let mut profiles = Vec::new();
            for item in auth["profiles"].as_array().context("缺少 TCP-AO Profile")? {
                let current = json!({"authType":"tcp-ao","profiles":[item]});
                let ring = netnexus_tcp_auth::AoListener::new(&current)?;
                profiles.push(Profile { ring, current });
            }
            ensure!(!profiles.is_empty(), "缺少 TCP-AO Profile");
            return Ok(Self {
                auth: json!({"authType":"tcp-ao"}),
                profiles,
            });
        }
        Ok(Self {
            auth,
            #[cfg(target_os = "linux")]
            profiles: Vec::new(),
        })
    }

    fn mode(&self) -> &str {
        self.auth["authType"].as_str().unwrap_or("none")
    }

    fn configure(&self, socket: &Socket, ipv6: bool) -> Result<bool> {
        #[cfg(target_os = "linux")]
        if !self.profiles.is_empty() {
            let mut configured = false;
            for profile in &self.profiles {
                if profile.ring.network().is_ipv6() == ipv6 {
                    profile.ring.configure(socket)?;
                    configured = true;
                }
            }
            return Ok(configured);
        }
        netnexus_tcp_auth::configure(socket, ipv6, &self.auth)
    }

    fn accept(&self, stream: &TcpStream) -> Result<Admission> {
        #[cfg(target_os = "linux")]
        if !self.profiles.is_empty() {
            let ip = stream.peer_addr()?.ip();
            let (index, profile) = self
                .profiles
                .iter()
                .enumerate()
                .find(|(_, p)| p.ring.contains(ip))
                .context("TCP 对端未匹配认证 Profile")?;
            let metadata = profile.ring.accept(stream)?;
            let handle = socket2::SockRef::from(stream).try_clone()?;
            return Ok((Some(metadata), Some((index, handle))));
        }
        Ok((
            netnexus_tcp_auth::matched_profile(stream, &self.auth)?,
            None,
        ))
    }
}

#[cfg(target_os = "linux")]
struct LiveSockets<'a> {
    v4: &'a Option<TcpListener>,
    v6: &'a Option<TcpListener>,
    clients: &'a Connections,
}

#[cfg(target_os = "linux")]
impl LiveSockets<'_> {
    fn listener(&self, profile: &Profile) -> Result<&TcpListener, &'static str> {
        let socket = if profile.ring.network().is_ipv6() {
            self.v6
        } else {
            self.v4
        };
        socket.as_ref().ok_or("TCP_AO_ROTATION_FAILED")
    }

    fn matching(&self, index: usize) -> impl Iterator<Item = &Socket> {
        self.clients
            .values()
            .filter_map(move |(i, s)| (*i == index).then_some(s))
    }

    fn advance(&self, profiles: &mut [Profile]) -> Result<(), &'static str> {
        for (i, p) in profiles.iter_mut().enumerate() {
            p.ring.advance(self.listener(p)?, self.matching(i))?;
        }
        Ok(())
    }

    fn reload(
        &self,
        profiles: &mut [Profile],
        auth: &Value,
    ) -> Result<Result<usize>, &'static str> {
        let candidates = || -> Result<Vec<(usize, Value)>> {
            ensure!(auth["authType"] == "tcp-ao", "缺少 TCP-AO 配置");
            netnexus_tcp_auth::validate(auth)?;
            let items = auth["profiles"].as_array().context("缺少 TCP-AO Profile")?;
            ensure!(
                items.len() == profiles.len(),
                "运行中不能增删 BMP TCP-AO Profile"
            );
            let mut changes = Vec::new();
            for (index, profile) in profiles.iter().enumerate() {
                let old = &profile.current["profiles"][0];
                let item = items
                    .iter()
                    .find(|p| p["id"] == old["id"])
                    .context("运行中不能更换 BMP TCP-AO Profile")?;
                ensure!(item["peer"] == old["peer"], "运行中不能修改 TCP-AO 对端");
                if old != item {
                    netnexus_tcp_auth::validate_schedule(item)?;
                    changes.push((index, json!({"authType":"tcp-ao","profiles":[item]})));
                }
            }
            Ok(changes)
        };
        let changes = match candidates() {
            Ok(changes) => changes,
            Err(error) => return Ok(Err(error)),
        };
        let mut disconnected = 0;
        for (pos, (index, next)) in changes.iter().enumerate() {
            let p = &mut profiles[*index];
            match p
                .ring
                .reload(self.listener(p)?, self.matching(*index), next)?
            {
                Ok(count) => disconnected += count,
                Err(error) => {
                    // The failing ring undoes its own listener changes. Restore
                    // all completed rings before admitting another connection.
                    for &(previous, _) in changes[..pos].iter().rev() {
                        let p = &mut profiles[previous];
                        p.ring
                            .reload(self.listener(p)?, self.matching(previous), &p.current)?
                            .map_err(|_| "TCP_AO_RELOAD_FAILED")?;
                    }
                    return Ok(Err(error));
                }
            }
        }
        for (index, next) in changes {
            profiles[index].current = next;
        }
        Ok(Ok(disconnected))
    }
}

pub(crate) struct Server {
    stop: watch::Sender<bool>,
    workers: JoinHandle<Option<&'static str>>,
    updates: mpsc::Sender<Reload>,
    pool: Arc<Pool>,
    threads: Threads,
}

fn listener(address: SocketAddr, auth: &Access) -> Result<Option<TcpListener>> {
    let listener = bind(address, auth).inspect_err(|error| {
        tracing::error!(%address, reason = %crate::failure_reason(error), "BMP TCP 监听失败");
    })?;
    if listener.is_some() {
        tracing::info!(%address, auth_type = auth.mode(), "BMP TCP 监听已启动");
    } else {
        tracing::debug!(%address, "BMP 未启用该监听地址");
    }
    Ok(listener)
}

fn bind(address: SocketAddr, auth: &Access) -> Result<Option<TcpListener>> {
    #[cfg(target_os = "linux")]
    if !auth.profiles.is_empty()
        && !auth
            .profiles
            .iter()
            .any(|p| p.ring.network().is_ipv6() == address.is_ipv6())
    {
        return Ok(None);
    }
    let optional = address.is_ipv6() && auth.mode() == "none";
    let sock = match Socket::new(Domain::for_address(address), Type::STREAM, None) {
        Ok(sock) => sock,
        Err(_) if optional => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    if address.is_ipv6() {
        sock.set_only_v6(true)?;
    }
    #[cfg(unix)]
    sock.set_reuse_address(true)?;
    if !auth.configure(&sock, address.is_ipv6())? {
        return Ok(None);
    }
    if let Err(err) = sock.bind(&address.into()) {
        if optional && err.kind() == std::io::ErrorKind::AddrNotAvailable {
            return Ok(None);
        }
        return Err(err.into());
    }
    sock.listen(LISTEN_BACKLOG)?;
    sock.set_nonblocking(true)?;
    Ok(Some(TcpListener::from_std(sock.into())?))
}

async fn accept(listener: &Option<TcpListener>) -> std::io::Result<(TcpStream, SocketAddr)> {
    match listener {
        Some(listener) => listener.accept().await,
        None => std::future::pending().await,
    }
}

impl Server {
    pub fn start(
        db: Database,
        config: Value,
        emit: Emit,
        auth: Value,
        on_failure: impl FnOnce(tokio::task::Id) + Send + 'static,
    ) -> Result<Self> {
        let auth = Access::new(auth)?;
        let port = number(&config["port"]).unwrap() as u16;
        let v4 = listener((Ipv4Addr::UNSPECIFIED, port).into(), &auth)?;
        let v6 = listener((Ipv6Addr::UNSPECIFIED, port).into(), &auth)?;
        ensure!(v4.is_some() || v6.is_some(), "未配置可用的 BMP 监听地址");
        let count = number(&config["threadCount"]).unwrap_or(settings::DEFAULT_THREADS) as usize;
        let (pool, threads) = Pool::new(count, db.clone(), emit)?;
        db.start();
        let incoming = pool.clone();
        let (stop, mut rx) = watch::channel(false);
        let (updates, mut requests) = mpsc::channel::<Reload>(1);
        let workers = tokio::spawn(async move {
            #[cfg(target_os = "linux")]
            let mut auth = auth;
            let mut connections = Connections::new();
            let mut clock = tokio::time::interval(AO_CLOCK_INTERVAL);
            clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let (drain, _) = watch::channel(false);
            let mut clients = JoinSet::new();
            let timeout_ms = number(&config["persistenceRefreshTimeoutMs"])
                .unwrap_or(settings::DEFAULT_REFRESH_MS) as i64;
            let mut sweep = tokio::time::interval(REFRESH_SWEEP_INTERVAL);
            sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let failure: Option<&'static str> = loop {
                let mut reload = None;
                let accept = tokio::select! {
                    _ = rx.changed() => break None,
                    Some(result) = clients.join_next_with_id() => {
                        let id = match &result { Ok((id,_))=> *id, Err(error)=>error.id() };
                        connections.remove(&id);
                        check_client(result.map(|_| ()));
                        continue;
                    }
                    _ = sweep.tick() => {
                        incoming.sweep(timeout_ms);
                        continue;
                    }
                    _ = clock.tick(), if auth.mode() == "tcp-ao" => None,
                    Some(request) = requests.recv() => { reload = Some(request); None }
                    stream = accept(&v4) => Some(stream),
                    stream = accept(&v6) => Some(stream),
                };
                #[cfg(target_os = "linux")]
                if !auth.profiles.is_empty() {
                    let live = LiveSockets {
                        v4: &v4,
                        v6: &v6,
                        clients: &connections,
                    };
                    if let Err(code) = live.advance(&mut auth.profiles) {
                        break Some(code);
                    }
                    if let Some(request) = reload.take() {
                        match live.reload(&mut auth.profiles, &request.auth) {
                            Ok(result) => {
                                let _ = request.reply.send(result);
                            }
                            Err(code) => break Some(code),
                        }
                    }
                }
                if let Some(request) = reload {
                    drop(request.auth);
                    let _ = request
                        .reply
                        .send(Err(anyhow::anyhow!("BMP 未启用 TCP-AO")));
                }
                let Some(accept) = accept else { continue };
                let (stream, remote) = match accept {
                    Ok(peer) => peer,
                    Err(error) => {
                        tracing::error!(port, %error, "BMP TCP 接收连接失败");
                        sleep(ACCEPT_BACKOFF).await;
                        continue;
                    }
                };
                // The lease covers the TCP handshake through the writer's CLOSE
                // acknowledgement. A full pool refuses the socket without queuing it.
                let Some(lease) = incoming.reserve(remote) else {
                    continue;
                };
                let Ok((profile, connection)) = auth.accept(&stream).inspect_err(|error| {
                    tracing::warn!(%remote, reason = %crate::failure_reason(error), "BMP TCP 认证拒绝连接");
                }) else {
                    continue;
                };
                let Ok(local) = stream.local_addr().inspect_err(|error| {
                    tracing::error!(%remote, %error, "无法获取 BMP 连接的本地地址");
                }) else {
                    continue;
                };
                tracing::info!(%local, %remote, auth_type = auth.mode(), "BMP TCP 客户端已连接");
                let task = clients.spawn(collect(
                    stream,
                    Parser::new(local, remote, config.clone(), profile),
                    drain.subscribe(),
                    lease,
                ));
                if let Some(connection) = connection {
                    connections.insert(task.id(), connection);
                }
            };
            drop((v4, v6, requests, auth));
            if failure.is_some() {
                for (_, socket) in connections.values() {
                    let _ = socket.shutdown(std::net::Shutdown::Both);
                }
                on_failure(tokio::task::id());
            }
            drop(connections);
            drain.send_replace(true);
            tracing::info!(port, clients = clients.len(), "BMP TCP 已停止监听");
            while let Some(result) = clients.join_next().await {
                check_client(result);
            }
            failure
        });
        Ok(Self {
            stop,
            workers,
            updates,
            pool,
            threads,
        })
    }

    pub fn status(&self) -> Value {
        self.pool.status()
    }

    pub async fn mutate(&self, method: String, args: Vec<Value>) -> Result<Value> {
        self.pool.mutate(method, args).await
    }

    pub fn id(&self) -> tokio::task::Id {
        self.workers.id()
    }

    pub async fn reload(&self, auth: Value) -> Result<Value> {
        let (reply, result) = oneshot::channel();
        self.updates
            .send(Reload { auth, reply })
            .await
            .map_err(|_| anyhow::anyhow!("BMP 已停止"))?;
        let count = result.await.context("BMP TCP-AO 已安全停止")??;
        Ok(json!({"disconnectedConnections": count}))
    }

    pub async fn stop(self) -> Option<&'static str> {
        let _ = self.stop.send(true);
        let failure = self.workers.await.unwrap_or_else(|error| {
            tracing::error!(panic = error.is_panic(), "BMP 监听任务异常退出");
            Some("BMP_LISTENER_FAILED")
        });
        drop(self.pool);
        if let Err(error) = tokio::task::spawn_blocking(move || {
            for thread in self.threads {
                let worker = thread.thread().clone();
                if thread.join().is_err() {
                    tracing::error!(worker = worker.name(), "BMP 工作线程异常退出");
                }
            }
        })
        .await
        {
            tracing::error!(panic = error.is_panic(), "BMP 工作线程回收失败");
        }
        failure
    }
}

fn check_client(result: Result<(), tokio::task::JoinError>) {
    if let Err(error) = result {
        tracing::error!(panic = error.is_panic(), "BMP 客户端任务异常退出");
    }
}

const READ_BUFFER: usize = 64 * 1024;
const MAX_FRAME: usize = 1024 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

// read_exact hides partial bytes. Track only incomplete reads so the status
// endpoint can account for a slow client without a lock per complete frame.
async fn fill(
    reader: &mut BufReader<TcpStream>,
    mut dst: &mut [u8],
    mut used: usize,
    lease: &Lease,
) -> Result<()> {
    while !dst.is_empty() {
        let count = reader.read(dst).await?;
        if count == 0 {
            if used == 0 {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
            }
            anyhow::bail!("BMP 帧未收完整，已收到 {used} 字节");
        }
        used += count;
        dst = &mut dst[count..];
        if !dst.is_empty() {
            lease.retained(used);
        }
    }
    Ok(())
}

// Bound each batch by both bytes and frame count. A blocked writer naturally
// backpressures this TCP connection instead of queuing unbounded updates.
async fn read_batch(reader: &mut BufReader<TcpStream>, lease: &Lease) -> Result<Vec<Vec<u8>>> {
    let mut frames = Vec::new();
    let mut size = 0;
    loop {
        let mut header = [0; HEADER_LEN];
        fill(reader, &mut header, 0, lease).await?;
        let len = frame_length(&header)?;
        ensure!((HEADER_LEN..=MAX_FRAME).contains(&len), "BMP 帧长度异常");
        let mut frame = vec![0; len];
        frame[..HEADER_LEN].copy_from_slice(&header);
        if len > HEADER_LEN && reader.buffer().is_empty() {
            lease.retained(HEADER_LEN);
        }
        fill(reader, &mut frame[HEADER_LEN..], HEADER_LEN, lease).await?;
        frames.push(frame);
        size += len;
        let buffer = reader.buffer();
        if size >= READ_BUFFER
            || frames.len() >= MAX_FRAMES_PER_BATCH
            || buffer.len() < HEADER_LEN
            || frame_length(&buffer[..HEADER_LEN]).map_or(true, |len| len > buffer.len())
        {
            break;
        }
    }
    Ok(frames)
}

async fn collect(
    stream: TcpStream,
    mut parser: Parser,
    mut stop: watch::Receiver<bool>,
    mut lease: Lease,
) {
    let mut reader = BufReader::with_capacity(READ_BUFFER, stream);
    let remote = lease.remote;
    let handshake = Instant::now() + HANDSHAKE_TIMEOUT;
    let mut draining = None;
    let mut failure = None;
    let reason = loop {
        // Keep the same read future when STOP races a partial header. Allow
        // buffered complete frames through, but never wait on a stalled peer
        // indefinitely or cut short an accepted parser/writer operation.
        let batch = {
            let buffered = reader.buffer();
            let complete = buffered.len() >= HEADER_LEN
                && frame_length(buffered).is_ok_and(|len| len <= buffered.len());
            let mut pending = std::pin::pin!(read_batch(&mut reader, &lease));
            if let Some(deadline) = draining {
                if !complete && Instant::now() >= deadline {
                    break "服务停止";
                }
                timeout_at(deadline, &mut pending).await
            } else {
                tokio::select! {
                    biased;
                    _=stop.changed()=>{
                        let deadline=Instant::now() + DRAIN_TIMEOUT;
                        draining=Some(deadline);
                        timeout_at(deadline,&mut pending).await
                    }
                    _=tokio::time::sleep_until(handshake),if !lease.initiated()=>{
                        tracing::warn!(%remote, timeout_secs = HANDSHAKE_TIMEOUT.as_secs(), "BMP 客户端初始化超时");
                        break "初始化超时";
                    },
                    frames=&mut pending=>Ok(frames),
                }
            }
        };
        let frames = match batch {
            Ok(Ok(frames)) => frames,
            Ok(Err(error)) => {
                if let Some(io) = error.downcast_ref::<io::Error>() {
                    if io.kind() == io::ErrorKind::UnexpectedEof {
                        break "对端关闭";
                    }
                    tracing::error!(%remote, %io, "BMP TCP 读取失败");
                    break "TCP 错误";
                }
                tracing::warn!(%remote, %error, "BMP 帧头或长度无效");
                break "无效帧";
            }
            Err(_) => break "服务停止",
        };
        match lease.process(parser, frames, reader.buffer().len()).await {
            Ok((next, false)) => parser = next,
            Ok((_, true)) => break "Termination",
            Err(error) => {
                failure = Some(error);
                break "处理失败";
            }
        }
    };
    lease.close().await;
    tracing::info!(%remote, reason, detail = failure.as_ref().map(crate::failure_reason), "BMP TCP 客户端连接已关闭");
}
