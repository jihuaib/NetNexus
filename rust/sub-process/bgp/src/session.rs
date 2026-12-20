//! One task per configured neighbor. A passive socket can also win while an active
//! connect is pending. An established session is never replaced by a second socket.
use crate::{
    config::{PeerConfig, MIN_HOLD_SECS},
    failure, outbound,
    rib::Rib,
    route::hex_bytes,
    Emit,
};
use anyhow::{bail, ensure, Context as _, Result};
use netnexus_bgp_codec::{
    decode_message, encode_message, frame_length, role, summary, Context, Message, Negotiated,
    HEADER_LEN, HOLD_TIME_DISABLED,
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
const ACCEPT_BACKOFF: Duration = Duration::from_millis(200);
const SHUTDOWN_GRACE: Duration = Duration::from_millis(250);
const PENDING_CONNECTIONS: usize = 1;
const PEER_REQUEST_CAPACITY: usize = 8;
const MAX_RAW_BYTES: usize = 64 * 1024;
const MAX_RAW_HEX_BYTES: usize = 256 * 1024;

mod state {
    pub(super) const IDLE: &str = "Idle";
    pub(super) const CONNECT: &str = "Connect";
    pub(super) const ACTIVE: &str = "Active";
    pub(super) const OPEN_SENT: &str = "OpenSent";
    pub(super) const OPEN_CONFIRM: &str = "OpenConfirm";
    pub(super) const ESTABLISHED: &str = "Established";
}

// Each pair is the error code and its code-specific subcode.
mod notification {
    use netnexus_bgp_codec::error_code;
    pub(super) const OPEN_ERROR: (u8, u8) = (error_code::OPEN, 0);
    pub(super) const BAD_PEER_AS: (u8, u8) = (error_code::OPEN, 2);
    pub(super) const BAD_IDENTIFIER: (u8, u8) = (error_code::OPEN, 3);
    pub(super) const UNACCEPTABLE_HOLD_TIME: (u8, u8) = (error_code::OPEN, 6);
    pub(super) const UNSUPPORTED_CAPABILITY: (u8, u8) = (error_code::OPEN, 7);
    pub(super) const ROLE_MISMATCH: (u8, u8) = (error_code::OPEN, 11);
    pub(super) const UPDATE_ERROR: (u8, u8) = (error_code::UPDATE, 0);
    pub(super) const HOLD_EXPIRED: (u8, u8) = (error_code::HOLD_EXPIRED, 0);
    pub(super) const FSM_ERROR: (u8, u8) = (error_code::FSM, 0);
    pub(super) const CEASE: u8 = error_code::CEASE;
    pub(super) const ADMINISTRATIVE_SHUTDOWN: u8 = 2;
}

pub(crate) const IO_TIMEOUT: Duration = Duration::from_secs(10);

pub fn listen(listener: TcpListener, peers: Inbound) -> JoinHandle<()> {
    tracing::info!(
        local = listener.local_addr().ok().map(tracing::field::display),
        "BGP TCP 开始监听"
    );
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, remote)) => {
                    tracing::info!(
                        peer = %remote,
                        local = stream.local_addr().ok().map(tracing::field::display),
                        "BGP TCP 收到连接"
                    );
                    if let Some(channel) = peers.read().unwrap().get(&remote.ip()) {
                        if channel.try_send(stream).is_err() {
                            tracing::warn!(peer = %remote, "BGP 邻居接入队列已满或已关闭");
                        }
                    } else {
                        tracing::warn!(peer = %remote, "BGP 拒绝未配置的邻居");
                    }
                }
                Err(e) => {
                    tracing::warn!(reason = ?e.kind(), "BGP TCP 接收连接失败");
                    sleep(ACCEPT_BACKOFF).await;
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
        let (tx, mut incoming) = mpsc::channel(PENDING_CONNECTIONS);
        let (raw, mut requests) = mpsc::channel(PEER_REQUEST_CAPACITY);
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
        runner.update(state::IDLE, None, None, None);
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
                        Some(_) = incoming.recv() => {
                            tracing::warn!(peer = %c.ip, "BGP 已有会话，拒绝重复连接");
                        },
                    }
                };
                let Err(error) = result else {
                    tracing::info!(peer = %c.ip, "BGP TCP 会话已关闭");
                    return;
                };
                if let Some(io) = error.downcast_ref::<std::io::Error>() {
                    if io.kind() == std::io::ErrorKind::UnexpectedEof {
                        tracing::info!(peer = %c.ip, "BGP TCP 对端已关闭连接");
                    } else {
                        tracing::error!(peer = %c.ip, reason = ?io.kind(), "BGP TCP 连接错误");
                    }
                } else {
                    tracing::warn!(peer = %c.ip, reason = %failure(&error), "BGP 会话中断");
                }
                runner.update(state::IDLE, None, None, Some(error.to_string()));
                if let Err(e) = runner.db.reset_peer(c.ip).await {
                    tracing::warn!(peer = %c.ip, reason = %failure(&e), "清理 BGP 邻居路由失败");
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
        tracing::info!(peer = %self.config.ip, "BGP 正在停止邻居会话");
        // The writer sends a Cease on an established connection. Do not let a
        // stalled TCP peer indefinitely delay reconfiguration or shutdown.
        if self
            .info
            .borrow()
            .iter()
            .any(|p| p["peerState"] == state::ESTABLISHED)
        {
            self.cease.send_replace(());
            if timeout(SHUTDOWN_GRACE, &mut self.task).await.is_ok() {
                return;
            }
            tracing::warn!(peer = %self.config.ip, "BGP 等待邻居会话关闭超时");
        }
        self.task.abort();
        let _ = (&mut self.task).await;
    }

    pub async fn send_raw(&self, hex: &str) -> Result<Value> {
        ensure!(
            self.info
                .borrow()
                .iter()
                .any(|p| p["peerState"] == state::ESTABLISHED),
            "邻居未处于 Established 状态"
        );
        ensure!(
            hex.len() <= MAX_RAW_HEX_BYTES
                && !hex.trim().is_empty()
                && hex
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() || c.is_ascii_whitespace()),
            "请输入完整的 BGP 十六进制报文"
        );
        let bytes = hex_bytes(hex)?;
        ensure!(bytes.len() <= MAX_RAW_BYTES, "单次最多发送 64 KiB");
        let length = bytes.len();
        let (tx, rx) = oneshot::channel();
        self.raw
            .try_send((bytes, tx))
            .map_err(|_| anyhow::anyhow!("邻居发送队列已满"))?;
        let count = timeout(IO_TIMEOUT, rx).await???;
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
                "vrfIndex": crate::config::DEFAULT_VRF_INDEX,
                "localIp": local.map(|a| a.to_string()).unwrap_or_else(|| "N/A".to_owned()),
                "localAs": c.local_as,
                "advertisedAs": c.open.asn,
                "confederationId": c.confed,
                "peerIp": c.ip,
                "peerAs": c.peer_as,
                "routerId": c.open.router_id,
                "peerType": c.peer_type as u8,
                "peerState": if enabled { state } else { state::IDLE },
                "addressFamily": f.app_id(),
                "addPathSendEnabled": neg.is_some_and(|n| n.send.add_path.contains(f)),
                "addPathReceiveEnabled": neg.is_some_and(|n| n.receive.add_path.contains(f)),
                "holdTime": neg.map_or(c.open.hold_time, |n| n.hold_time),
                "lastError": error
            });
            rows.push(row);
        }
        let previous = self.status.send_replace(rows.clone());
        for (index, row) in rows.into_iter().enumerate() {
            tracing::info!(
                peer = %c.ip,
                family = %summary::family(&c.open.families[index]),
                from = previous.get(index).and_then(|p| p["peerState"].as_str()).unwrap_or(state::IDLE),
                to = row["peerState"].as_str().unwrap_or(state),
                hold_time = %row["holdTime"],
                add_path_send = %row["addPathSendEnabled"],
                add_path_receive = %row["addPathReceiveEnabled"],
                "BGP peer FSM"
            );
            (self.emit)("bgp:peerChange", row);
        }
    }

    async fn active(&self) -> TcpStream {
        let c = &self.config;
        let remote = SocketAddr::new(c.ip, c.port.expect("active peer has remote port"));
        loop {
            self.update(state::CONNECT, None, None, None);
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
            let (error, reason) = match timeout(IO_TIMEOUT, connect).await {
                Ok(Ok(s)) => {
                    tracing::info!(
                        peer = %remote,
                        local = s.local_addr().ok().map(tracing::field::display),
                        "BGP TCP 主动连接成功"
                    );
                    return s;
                }
                Ok(Err(e)) => (e.to_string(), e.kind()),
                Err(e) => (e.to_string(), std::io::ErrorKind::TimedOut),
            };
            tracing::warn!(peer = %remote, retry_seconds = c.retry, ?reason, "BGP TCP 主动连接失败");
            self.update(state::ACTIVE, None, None, Some(error));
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
        self.send(&mut stream, &Message::Open(c.open.clone()), &init)
            .await?;
        self.update(state::OPEN_SENT, Some(local), None, None);
        let remote = match timeout(IO_TIMEOUT, self.read(&mut stream, &init)).await? {
            Ok(Message::Open(v)) => v,
            _ => {
                return self
                    .reject(&mut stream, notification::OPEN_ERROR, "期待有效的 OPEN")
                    .await
            }
        };
        if remote.asn != c.peer_as {
            tracing::warn!(
                peer = %c.ip,
                expected_as = c.peer_as,
                received_as = remote.asn,
                "BGP OPEN 邻居 AS 不匹配"
            );
            return self
                .reject(&mut stream, notification::BAD_PEER_AS, "邻居 AS 不匹配")
                .await;
        }
        if c.requires_confed_as4 && !remote.four_octet_asns {
            let mut data = vec![
                netnexus_bgp_codec::capability::FOUR_OCTET_ASN,
                size_of::<u32>() as u8,
            ];
            data.extend(c.open.asn.to_be_bytes());
            return self
                .reject_with_data(
                    &mut stream,
                    notification::UNSUPPORTED_CAPABILITY,
                    "联盟邻居未通告 AS4 能力",
                    data,
                )
                .await;
        }
        if remote.router_id.is_unspecified()
            || remote.router_id.is_multicast()
            || (remote.router_id == c.open.router_id && c.local_as == c.peer_as)
        {
            return self
                .reject(
                    &mut stream,
                    notification::BAD_IDENTIFIER,
                    "无效的邻居 Router ID",
                )
                .await;
        }
        if remote.hold_time != HOLD_TIME_DISABLED && remote.hold_time < MIN_HOLD_SECS {
            return self
                .reject(
                    &mut stream,
                    notification::UNACCEPTABLE_HOLD_TIME,
                    "无效的保持时间",
                )
                .await;
        }
        if let (Some(local_role), Some(remote_role)) = (c.open.role, remote.role) {
            if !matches!(
                (local_role, remote_role),
                (role::PROVIDER, role::CUSTOMER)
                    | (role::CUSTOMER, role::PROVIDER)
                    | (role::ROUTE_SERVER, role::ROUTE_SERVER_CLIENT)
                    | (role::ROUTE_SERVER_CLIENT, role::ROUTE_SERVER)
                    | (role::PEER, role::PEER)
            ) {
                return self
                    .reject(&mut stream, notification::ROLE_MISMATCH, "BGP Role 不匹配")
                    .await;
            }
        }
        let mut neg = c.open.negotiate(&remote);
        neg.families.retain(|f| c.open.families.contains(f));
        if neg.families.is_empty() {
            return self
                .reject(
                    &mut stream,
                    notification::UNSUPPORTED_CAPABILITY,
                    "邻居无共同地址族",
                )
                .await;
        }
        tracing::info!(
            peer = %c.ip,
            peer_as = remote.asn,
            router_id = %remote.router_id,
            hold_time = neg.hold_time,
            four_octet_asns = neg.send.four_octet_asns,
            route_refresh = neg.route_refresh,
            families = ?neg.families,
            "BGP OPEN 协商完成"
        );
        self.send(&mut stream, &Message::Keepalive, &neg.send)
            .await?;
        self.update(state::OPEN_CONFIRM, Some(local), Some(&neg), None);
        let hold = Duration::from_secs(neg.hold_time.into());
        let handshake = if hold.is_zero() { IO_TIMEOUT } else { hold };
        match timeout(handshake, self.read(&mut stream, &neg.receive)).await {
            Ok(Ok(Message::Keepalive)) => {}
            Err(_) => {
                return self
                    .reject(
                        &mut stream,
                        notification::HOLD_EXPIRED,
                        "等待 KEEPALIVE 超时",
                    )
                    .await
            }
            _ => {
                return self
                    .reject(&mut stream, notification::FSM_ERROR, "期待 KEEPALIVE")
                    .await
            }
        }
        self.update(state::ESTABLISHED, Some(local), Some(&neg), None);
        let (refresh, rx) = mpsc::channel(PEER_REQUEST_CAPACITY);
        let (mut input, mut output) = stream.split();
        let receive = async {
            loop {
                let message = self.read(&mut input, &neg.receive);
                let msg = if hold.is_zero() {
                    message.await
                } else {
                    timeout(hold, message).await.inspect_err(|_| {
                        tracing::warn!(peer = %c.ip, hold_time = neg.hold_time, "BGP hold timer expired");
                    }).context("保持时间超时")?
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
                            self.db.receive(c.ip, update).await.inspect_err(|e| {
                                tracing::error!(peer = %c.ip, reason = %failure(e), "BGP 接收路由入库失败");
                            })?;
                        }
                    }
                    Message::RouteRefresh(f) if neg.route_refresh && neg.families.contains(&f) => {
                        refresh.try_send(f).context("路由刷新请求过多")?;
                    }
                    Message::Notification { code, subcode, .. } => {
                        tracing::warn!(peer = %c.ip, code, subcode, "BGP 邻居发送 NOTIFICATION，结束会话");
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
            let _ = self
                .send(
                    &mut stream,
                    &Message::Notification {
                        code: notification::CEASE,
                        subcode: notification::ADMINISTRATIVE_SHUTDOWN,
                        data: vec![],
                    },
                    &neg.send,
                )
                .await;
        }
        if let Err(e) = &result {
            let error = if e.is::<tokio::time::error::Elapsed>() {
                notification::HOLD_EXPIRED
            } else {
                notification::UPDATE_ERROR
            };
            if !e.is::<std::io::Error>() && !e.to_string().starts_with("邻居通知") {
                let _ = self.reject(&mut stream, error, "会话终止").await;
            }
        }
        result
    }
    async fn reject(
        &self,
        stream: &mut TcpStream,
        error: (u8, u8),
        reason: &'static str,
    ) -> Result<()> {
        self.reject_with_data(stream, error, reason, Vec::new())
            .await
    }

    async fn reject_with_data(
        &self,
        stream: &mut TcpStream,
        (code, subcode): (u8, u8),
        reason: &'static str,
        data: Vec<u8>,
    ) -> Result<()> {
        tracing::warn!(peer = %self.config.ip, code, subcode, reason, "BGP 拒绝报文");
        self.send(
            stream,
            &Message::Notification {
                code,
                subcode,
                data,
            },
            &Context::default(),
        )
        .await?;
        bail!(reason)
    }

    async fn send(&self, stream: &mut TcpStream, msg: &Message, ctx: &Context) -> Result<()> {
        let packet = encode_message(msg, ctx)?;
        timeout(IO_TIMEOUT, stream.write_all(&packet)).await
            .inspect_err(|_| tracing::warn!(peer = %self.config.ip, bytes = packet.len(), "BGP 发送超时"))?
            .inspect_err(|e| {
                tracing::warn!(peer = %self.config.ip, bytes = packet.len(), reason = ?e.kind(), "BGP 发送失败");
            })?;
        tracing::info!(peer = %self.config.ip, bytes = packet.len(), "send {}", summary::message(msg));
        Ok(())
    }

    async fn read(
        &self,
        stream: &mut (impl AsyncReadExt + Unpin),
        context: &Context,
    ) -> Result<Message> {
        let mut header = [0; HEADER_LEN];
        stream.read_exact(&mut header).await?;
        let len = frame_length(&header).inspect_err(|e| {
            tracing::warn!(peer = %self.config.ip, reason = %failure(e), "BGP 报文头无效");
        })?;
        let mut buf = vec![0; len];
        buf[..HEADER_LEN].copy_from_slice(&header);
        stream.read_exact(&mut buf[HEADER_LEN..]).await?;
        let mut msg = decode_message(&buf, context).inspect_err(|e| {
            tracing::warn!(peer = %self.config.ip, bytes = len, reason = %failure(e), "BGP 报文解析失败");
        })?;
        tracing::info!(peer = %self.config.ip, bytes = len, "recv {}", summary::packet(&msg, &buf));
        // The decoder resolves AS4 for capable receivers. A legacy local OPEN
        // explicitly selects the original two-octet My AS instead.
        if let Message::Open(open) = &mut msg {
            if !self.config.open.four_octet_asns {
                open.asn =
                    u16::from_be_bytes(buf[netnexus_bgp_codec::open_field::ASN].try_into()?).into();
            }
        }
        Ok(msg)
    }
}
