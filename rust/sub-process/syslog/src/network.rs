#[cfg(test)]
#[path = "ci_ipv6.rs"]
mod ci_ipv6;

use crate::{
    framing::{Decoder, Outcome},
    history::Sink,
    Config,
};
use socket2::{Domain, Socket, Type};
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpStream, UdpSocket},
    sync::watch,
    task::JoinSet,
    time::{sleep, timeout},
};
use tracing::warn;

const DUAL_STACK_LISTENERS: usize = 2;
const LISTEN_BACKLOG: i32 = 128;
const UDP_BUFFER_BYTES: usize = u16::MAX as usize;
const TCP_READ_BYTES: usize = 8 * 1024;
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_CLIENTS_PER_LISTENER: usize = 128;
const RETRY_DELAY: Duration = Duration::from_millis(100);

fn bind(address: SocketAddr, kind: Type) -> io::Result<Socket> {
    let socket = Socket::new(Domain::for_address(address), kind, None)?;
    if address.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    #[cfg(unix)]
    if kind == Type::STREAM {
        socket.set_reuse_address(true)?;
    }
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    Ok(socket)
}

fn bind_tcp(address: SocketAddr) -> io::Result<TcpListener> {
    let socket = bind(address, Type::STREAM)?;
    socket.listen(LISTEN_BACKLOG)?;
    TcpListener::from_std(socket.into())
}

fn bind_udp(address: SocketAddr) -> io::Result<UdpSocket> {
    UdpSocket::from_std(bind(address, Type::DGRAM)?.into())
}

fn listeners<T>(
    enabled: bool,
    protocol: &str,
    port: u16,
    loopback: bool,
    bind_socket: fn(SocketAddr) -> io::Result<T>,
) -> Result<Vec<T>, String> {
    if !enabled {
        return Ok(Vec::new());
    }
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
    let primary = bind_socket((v4, port).into()).map_err(|error| {
        let hint = match error.kind() {
            io::ErrorKind::AddrInUse => "端口已被占用，可修改监听端口后重试",
            io::ErrorKind::PermissionDenied => "监听权限不足，请更换端口或检查服务权限",
            _ => "无法监听",
        };
        format!("Syslog服务器启动失败，{protocol} {port} {hint} ({error})")
    })?;
    let mut sockets = vec![primary];
    match bind_socket((v6, port).into()) {
        Ok(secondary) => sockets.push(secondary),
        Err(error) => warn!(%error, protocol, port, "Syslog IPv6 listener unavailable"),
    }
    Ok(sockets)
}

pub(crate) struct Sockets {
    udp: Vec<UdpSocket>,
    tcp: Vec<TcpListener>,
}

impl Sockets {
    // Do not spawn any tasks until every required listener has been bound.
    // A later bind error drops any sockets already acquired.
    pub fn bind(config: &Config, loopback: bool) -> Result<Self, String> {
        Ok(Self {
            udp: listeners(config.enable_udp, "UDP", config.port, loopback, bind_udp)?,
            tcp: listeners(config.enable_tcp, "TCP", config.port, loopback, bind_tcp)?,
        })
    }

    pub fn run(self, sink: &Sink) -> Runtime {
        let (shutdown, _) = watch::channel(());
        let mut runtime = Runtime {
            udp6: self.udp.len() == DUAL_STACK_LISTENERS,
            tcp6: self.tcp.len() == DUAL_STACK_LISTENERS,
            tasks: JoinSet::new(),
            shutdown,
        };
        for socket in self.udp {
            runtime.tasks.spawn(receive_udp(
                socket,
                sink.clone(),
                runtime.shutdown.subscribe(),
            ));
        }
        for listener in self.tcp {
            runtime.tasks.spawn(accept_tcp(
                listener,
                sink.clone(),
                runtime.shutdown.subscribe(),
            ));
        }
        runtime
    }
}

pub(crate) struct Runtime {
    pub udp6: bool,
    pub tcp6: bool,
    tasks: JoinSet<()>,
    shutdown: watch::Sender<()>,
}

impl Runtime {
    pub async fn stop(mut self) {
        let _ = self.shutdown.send(());
        while let Some(result) = self.tasks.join_next().await {
            if let Err(error) = result {
                warn!(%error, "Syslog receiver task exited unexpectedly");
            }
        }
    }
}

async fn receive_udp(socket: UdpSocket, sink: Sink, mut shutdown: watch::Receiver<()>) {
    // Always receive the full datagram so byteLength survives display truncation.
    let mut buffer = vec![0; UDP_BUFFER_BYTES];
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            result = socket.recv_from(&mut buffer) => match result {
                Ok((size, peer)) => {
                    sink.record(peer, "UDP", &buffer[..size], Outcome::Complete).await;
                }
                Err(error) => {
                    warn!(%error, "Syslog UDP receive failed");
                    sleep(RETRY_DELAY).await;
                }
            },
        }
    }
}

async fn accept_tcp(listener: TcpListener, sink: Sink, mut shutdown: watch::Receiver<()>) {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            Some(result) = clients.join_next(), if !clients.is_empty() => {
                if let Err(error) = result {
                    warn!(%error, "Syslog TCP reader exited unexpectedly");
                }
            }
            // Leave excess connections in the bounded kernel backlog instead of
            // spawning unlimited reader tasks or collecting unbounded payloads.
            accepted = listener.accept(), if clients.len() < MAX_CLIENTS_PER_LISTENER => {
                match accepted {
                    Ok((stream, peer)) => {
                        clients.spawn(read_tcp(stream, peer, sink.clone(), IDLE_TIMEOUT));
                    }
                    Err(error) => {
                        warn!(%error, "Syslog TCP accept failed");
                        sleep(RETRY_DELAY).await;
                    }
                }
            }
        }
    }
    drop(listener);
    clients.shutdown().await;
}

async fn read_tcp(mut stream: TcpStream, peer: SocketAddr, sink: Sink, idle: Duration) {
    let mut decoder = Decoder::new(sink.limit);
    let mut buffer = [0; TCP_READ_BYTES];
    loop {
        let bytes = match timeout(idle, stream.read(&mut buffer)).await {
            Ok(Ok(0)) | Err(_) => break,
            Ok(Ok(bytes)) => bytes,
            Ok(Err(error)) => {
                warn!(%peer, %error, "Syslog TCP read failed");
                break;
            }
        };
        for &b in &buffer[..bytes] {
            if let Some(frame) = decoder.push(b) {
                sink.record(peer, "TCP", &frame.bytes, frame.outcome).await;
                if matches!(frame.outcome, Outcome::Error(_)) {
                    return;
                }
            }
        }
    }
    if let Some(frame) = decoder.finish() {
        sink.record(peer, "TCP", &frame.bytes, frame.outcome).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncWriteExt, sync::broadcast};

    #[tokio::test]
    async fn idle_disconnect_flushes_pending_line() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut writer = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        writer.write_all(b"<13>pending").await.unwrap();
        let (reader, peer) = listener.accept().await.unwrap();
        let sink = Sink {
            history: Default::default(),
            events: broadcast::channel(8).0,
            limit: 128,
        };
        timeout(
            Duration::from_secs(2),
            read_tcp(reader, peer, sink.clone(), Duration::from_millis(30)),
        )
        .await
        .unwrap();
        let history = sink.history.lock().await;
        assert_eq!(history.detail(1).unwrap()["message"], "pending");
    }
}
