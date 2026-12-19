//! One task per configured neighbor. A passive socket can also win while an active
//! connect is pending. An established session is never replaced by a second socket.
use crate::{config::PeerConfig, outbound, rib::Rib, route::hex_bytes, Emit};
use anyhow::{bail, ensure, Context as _, Result};
use netnexus_bgp_codec::{
    decode_message, encode_message, frame_length, Context, Message, Negotiated, HEADER_LEN,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpSocket, TcpStream},
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::{sleep, timeout},
};

pub type Inbound = Arc<RwLock<BTreeMap<IpAddr, mpsc::Sender<TcpStream>>>>;
pub type Raw = (Vec<u8>, oneshot::Sender<Result<usize>>);
const WAIT: Duration = Duration::from_secs(10);

pub fn listen(listener: TcpListener, peers: Inbound) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, remote)) => {
                    if let Some(channel) = peers.read().unwrap().get(&remote.ip()) {
                        let _ = channel.try_send(stream);
                    }
                }
                Err(e) => {
                    tracing::warn!("BGP accept: {e}");
                    sleep(Duration::from_millis(200)).await;
                }
            }
        }
    })
}

pub struct Peer {
    pub config: PeerConfig,
    pub info: watch::Receiver<Vec<Value>>,
    task: JoinHandle<()>,
    raw: mpsc::Sender<Raw>,
    cease: watch::Sender<()>,
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Peer {
    pub fn spawn(
        config: PeerConfig,
        peers: &Inbound,
        db: Rib,
        changes: watch::Receiver<()>,
        emit: Emit,
    ) -> Self {
        let (tx, mut incoming) = mpsc::channel(1);
        let (raw, mut requests) = mpsc::channel(8);
        let (cease, mut closing) = watch::channel(());
        peers.write().unwrap().insert(config.ip, tx);
        let (status, info) = watch::channel(vec![]);
        let runner = Runner {
            config: config.clone(),
            db,
            changes,
            emit,
            status,
        };
        runner.update("Idle", None, None, None);
        let task = tokio::spawn(async move {
            let c = &runner.config;
            loop {
                let stream = tokio::select! {
                    incoming = incoming.recv() => match incoming {
                        Some(stream) => stream,
                        None => return,
                    },
                    stream = runner.active(), if c.port.is_some() => stream,
                };
                let established = runner.session(stream, &mut requests, &mut closing);
                tokio::pin!(established);
                let result = loop {
                    tokio::select! {
                        res = &mut established => break res,
                        Some(_) = incoming.recv() => {},
                    }
                };
                if result.is_ok() {
                    return;
                }
                if let Err(error) = &result {
                    tracing::debug!("BGP peer {}: {error}", c.ip);
                }
                runner.update("Idle", None, None, result.err().map(|e| e.to_string()));
                if let Err(e) = runner.db.reset_peer(c.ip).await {
                    tracing::warn!("清理 BGP 邻居路由失败: {e}");
                }
                if c.port.is_some() {
                    sleep(Duration::from_secs(c.retry)).await;
                }
            }
        });
        Self {
            config,
            info,
            task,
            raw,
            cease,
        }
    }

    pub async fn close(mut self) {
        // The writer sends a Cease on an established connection. Do not let a
        // stalled TCP peer indefinitely delay reconfiguration or shutdown.
        if self
            .info
            .borrow()
            .iter()
            .any(|p| p["peerState"] == "Established")
        {
            self.cease.send_replace(());
            if timeout(Duration::from_millis(250), &mut self.task)
                .await
                .is_ok()
            {
                return;
            }
        }
        self.task.abort();
        let _ = (&mut self.task).await;
    }

    pub async fn send_raw(&self, hex: &str) -> Result<Value> {
        ensure!(
            self.info
                .borrow()
                .iter()
                .any(|p| p["peerState"] == "Established"),
            "邻居未处于 Established 状态"
        );
        ensure!(
            hex.len() <= 262144
                && !hex.trim().is_empty()
                && hex
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() || c.is_ascii_whitespace()),
            "请输入完整的 BGP 十六进制报文"
        );
        let bytes = hex_bytes(hex)?;
        ensure!(bytes.len() <= 65536, "单次最多发送 64 KiB");
        let length = bytes.len();
        let (tx, rx) = oneshot::channel();
        self.raw
            .try_send((bytes, tx))
            .map_err(|_| anyhow::anyhow!("邻居发送队列已满"))?;
        let count = timeout(WAIT, rx).await???;
        Ok(json!({"packetCount": count, "byteLength": length}))
    }
}

struct Runner {
    config: PeerConfig,
    db: Rib,
    changes: watch::Receiver<()>,
    emit: Emit,
    status: watch::Sender<Vec<Value>>,
}

impl Runner {
    fn update(
        &self,
        state: &str,
        local: Option<IpAddr>,
        neg: Option<&Negotiated>,
        error: Option<String>,
    ) {
        let c = &self.config;
        let mut rows = vec![];
        for f in &c.open.families {
            let enabled = neg.is_none_or(|n| n.families.contains(f));
            let row = json!({
                "vrfIndex": 0,
                "localIp": local.map(|a| a.to_string()).unwrap_or_else(|| "N/A".to_owned()),
                "localAs": c.local_as,
                "advertisedAs": c.open.asn,
                "confederationId": c.confed,
                "peerIp": c.ip,
                "peerAs": c.peer_as,
                "routerId": c.open.router_id,
                "peerType": c.peer_type,
                "peerState": if enabled { state } else { "Idle" },
                "addressFamily": f.app_id(),
                "addPathSendEnabled": neg.is_some_and(|n| n.send.add_path.contains(f)),
                "addPathReceiveEnabled": neg.is_some_and(|n| n.receive.add_path.contains(f)),
                "holdTime": neg.map_or(c.open.hold_time, |n| n.hold_time),
                "lastError": error
            });
            rows.push(row);
        }
        self.status.send_replace(rows.clone());
        for row in rows {
            (self.emit)("bgp:peerChange", row);
        }
    }

    async fn active(&self) -> TcpStream {
        let c = &self.config;
        let remote = SocketAddr::new(c.ip, c.port.expect("active peer has remote port"));
        loop {
            self.update("Connect", None, None, None);
            let connect = async {
                let s = if c.ip.is_ipv4() {
                    TcpSocket::new_v4()?
                } else {
                    TcpSocket::new_v6()?
                };
                if let Some(src) = c.source {
                    s.bind(SocketAddr::new(src, 0))?;
                }
                s.connect(remote).await
            };
            let error = match timeout(WAIT, connect).await {
                Ok(Ok(s)) => return s,
                Ok(Err(e)) => e.to_string(),
                Err(e) => e.to_string(),
            };
            self.update("Active", None, None, Some(error));
            sleep(Duration::from_secs(c.retry)).await;
        }
    }

    async fn session(
        &self,
        mut stream: TcpStream,
        raw: &mut mpsc::Receiver<Raw>,
        closing: &mut watch::Receiver<()>,
    ) -> Result<()> {
        stream.set_nodelay(true)?;
        let c = &self.config;
        let local = stream.local_addr()?.ip();
        let init = Context::default();
        send(&mut stream, &Message::Open(c.open.clone()), &init).await?;
        self.update("OpenSent", Some(local), None, None);
        let remote = match timeout(WAIT, read(&mut stream, &init)).await? {
            Ok(Message::Open(v)) => v,
            _ => return reject(&mut stream, 2, 0, "期待有效的 OPEN").await,
        };
        if remote.asn != c.peer_as {
            return reject(&mut stream, 2, 2, "邻居 AS 不匹配").await;
        }
        if remote.router_id.is_unspecified()
            || remote.router_id.is_multicast()
            || (remote.router_id == c.open.router_id && c.local_as == c.peer_as)
        {
            return reject(&mut stream, 2, 3, "无效的邻居 Router ID").await;
        }
        if matches!(remote.hold_time, 1 | 2) {
            return reject(&mut stream, 2, 6, "无效的保持时间").await;
        }
        if let (Some(local_role), Some(remote_role)) = (c.open.role, remote.role) {
            if !matches!(
                (local_role, remote_role),
                (0, 3) | (3, 0) | (1, 2) | (2, 1) | (4, 4)
            ) {
                return reject(&mut stream, 2, 11, "BGP Role 不匹配").await;
            }
        }
        let mut neg = c.open.negotiate(&remote);
        neg.families.retain(|f| c.open.families.contains(f));
        if neg.families.is_empty() {
            return reject(&mut stream, 2, 7, "邻居无共同地址族").await;
        }
        send(&mut stream, &Message::Keepalive, &neg.send).await?;
        self.update("OpenConfirm", Some(local), Some(&neg), None);
        let hold = Duration::from_secs(neg.hold_time.into());
        let handshake = if hold.is_zero() { WAIT } else { hold };
        match timeout(handshake, read(&mut stream, &neg.receive)).await {
            Ok(Ok(Message::Keepalive)) => {}
            Err(_) => return reject(&mut stream, 4, 0, "等待 KEEPALIVE 超时").await,
            _ => return reject(&mut stream, 5, 0, "期待 KEEPALIVE").await,
        }
        self.update("Established", Some(local), Some(&neg), None);
        let (refresh, rx) = mpsc::channel(8);
        let (mut input, mut output) = stream.split();
        let receive = async {
            loop {
                let message = read(&mut input, &neg.receive);
                let msg = if hold.is_zero() {
                    message.await
                } else {
                    timeout(hold, message).await.context("保持时间超时")?
                }?;
                match msg {
                    Message::Keepalive => {}
                    Message::Update(update) => {
                        ensure!(
                            update
                                .announced
                                .iter()
                                .chain(update.withdrawn.iter())
                                .all(|n| neg.families.contains(&n.family)),
                            "收到未协商的地址族"
                        );
                        if !update.announced.is_empty() || !update.withdrawn.is_empty() {
                            self.db.receive(c.ip, update).await?;
                        }
                    }
                    Message::RouteRefresh(f) if neg.route_refresh && neg.families.contains(&f) => {
                        refresh.try_send(f).context("路由刷新请求过多")?;
                    }
                    Message::Notification { code, subcode, .. } => {
                        bail!("邻居通知 {code}/{subcode}")
                    }
                    _ => bail!("邻居状态错误"),
                }
            }
        };
        let writer = outbound::Writer {
            config: c,
            neg: &neg,
            local,
            db: &self.db,
        };
        let result = tokio::select! {
            _ = closing.changed() => Ok(()),
            result = receive => result,
            result = writer.run(&mut output, self.changes.clone(), rx, raw) => result,
        };
        if result.is_ok() {
            let _ = send(
                &mut stream,
                &Message::Notification {
                    code: 6,
                    subcode: 2,
                    data: vec![],
                },
                &neg.send,
            )
            .await;
        }
        if let Err(e) = &result {
            let (code, subcode) = if e.is::<tokio::time::error::Elapsed>() {
                (4, 0)
            } else {
                (3, 0)
            };
            if !e.is::<std::io::Error>() && !e.to_string().starts_with("邻居通知") {
                let _ = reject(&mut stream, code, subcode, "会话终止").await;
            }
        }
        result
    }
}

async fn reject(stream: &mut TcpStream, code: u8, subcode: u8, reason: &str) -> Result<()> {
    send(
        stream,
        &Message::Notification {
            code,
            subcode,
            data: vec![],
        },
        &Context::default(),
    )
    .await?;
    bail!("{reason}")
}

async fn send(stream: &mut TcpStream, msg: &Message, ctx: &Context) -> Result<()> {
    timeout(WAIT, stream.write_all(&encode_message(msg, ctx)?)).await??;
    Ok(())
}

async fn read(stream: &mut (impl AsyncReadExt + Unpin), context: &Context) -> Result<Message> {
    let mut header = [0; HEADER_LEN];
    stream.read_exact(&mut header).await?;
    let mut buf = vec![0; frame_length(&header)?];
    buf[..HEADER_LEN].copy_from_slice(&header);
    stream.read_exact(&mut buf[HEADER_LEN..]).await?;
    decode_message(&buf, context)
}
