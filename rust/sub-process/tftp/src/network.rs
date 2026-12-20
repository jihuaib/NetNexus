use crate::{
    history::History,
    session,
    wire::{Error, Request},
    Config,
};
use netnexus_transfer_fs::Root;
use socket2::{Domain, Socket, Type};
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::UdpSocket,
    sync::{watch, Semaphore},
    task::JoinSet,
    time::sleep,
};
use tracing::warn;

const MAX_SESSIONS_PER_LISTENER: usize = 128;
const DUAL_STACK_LISTENERS: usize = 2;
// Reserve half of the session budget for new requests.
const DALLY_SLOTS: usize = MAX_SESSIONS_PER_LISTENER / 2;
const RECEIVE_RETRY_DELAY: Duration = Duration::from_millis(100);
pub(super) const DATAGRAM_BUFFER_BYTES: usize = u16::MAX as usize;
const EPHEMERAL_PORT: u16 = 0;

fn socket(address: SocketAddr) -> io::Result<UdpSocket> {
    let udp = Socket::new(Domain::for_address(address), Type::DGRAM, None)?;
    if address.is_ipv6() {
        udp.set_only_v6(true)?;
    }
    // macOS can reject a valid RFC 2348 DATA packet at the default UDP send limit.
    if udp.send_buffer_size()? < DATAGRAM_BUFFER_BYTES {
        udp.set_send_buffer_size(DATAGRAM_BUFFER_BYTES)?;
    }
    if udp.recv_buffer_size()? < DATAGRAM_BUFFER_BYTES {
        udp.set_recv_buffer_size(DATAGRAM_BUFFER_BYTES)?;
    }
    udp.set_nonblocking(true)?;
    udp.bind(&address.into())?;
    UdpSocket::from_std(udp.into())
}

pub fn bind(config: &Config, loopback: bool) -> Result<Vec<UdpSocket>, String> {
    let (v4, v6) = if loopback {
        (Ipv4Addr::LOCALHOST, Ipv6Addr::LOCALHOST)
    } else {
        (Ipv4Addr::UNSPECIFIED, Ipv6Addr::UNSPECIFIED)
    };
    let port = config.port;
    let primary = socket((v4, port).into()).map_err(|error| {
        let hint = match error.kind() {
            io::ErrorKind::AddrInUse => "端口已被占用",
            io::ErrorKind::PermissionDenied => "监听权限不足",
            _ => "无法监听",
        };
        format!("TFTP服务器启动失败，UDP {port} {hint} ({error})")
    })?;
    let mut sockets = vec![primary];
    match socket((v6, port).into()) {
        Ok(secondary) => sockets.push(secondary),
        Err(error) => warn!(%error, port, "TFTP IPv6 listener unavailable"),
    }
    Ok(sockets)
}

pub struct Server {
    pub config: Config,
    pub root: Root,
    pub history: History,
    pub dally_slots: Semaphore,
}

pub struct Runtime {
    pub server: Arc<Server>,
    pub ipv6: bool,
    tasks: JoinSet<()>,
    shutdown: watch::Sender<()>,
}

impl Runtime {
    pub fn run(sockets: Vec<UdpSocket>, config: Config, root: Root, history: History) -> Self {
        let server = Arc::new(Server {
            config,
            root,
            history,
            // Keep capacity for new clients while completed WRQs await a possible retry.
            dally_slots: Semaphore::new(DALLY_SLOTS),
        });
        let mut runtime = Self {
            server,
            ipv6: sockets.len() == DUAL_STACK_LISTENERS,
            tasks: JoinSet::new(),
            shutdown: watch::channel(()).0,
        };
        for listener in sockets {
            runtime.tasks.spawn(listen(
                listener,
                runtime.server.clone(),
                runtime.shutdown.subscribe(),
            ));
        }
        runtime
    }

    pub async fn stop(mut self) {
        let _ = self.shutdown.send(());
        while let Some(result) = self.tasks.join_next().await {
            if let Err(error) = result {
                warn!(%error, "TFTP listener exited unexpectedly");
            }
        }
    }
}

async fn listen(listener: UdpSocket, server: Arc<Server>, mut shutdown: watch::Receiver<()>) {
    let mut sessions = JoinSet::new();
    let mut buffer = vec![0; DATAGRAM_BUFFER_BYTES];
    loop {
        let result = tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            Some(result) = sessions.join_next(), if !sessions.is_empty() => {
                if let Err(error) = result {
                    warn!(%error, "TFTP session exited unexpectedly");
                }
                continue;
            }
            result = listener.recv_from(&mut buffer) => result,
        };
        let (len, peer) = match result {
            Ok(received) => received,
            Err(error) => {
                warn!(%error, "TFTP UDP receive failed");
                sleep(RECEIVE_RETRY_DELAY).await;
                continue;
            }
        };
        let packet = &buffer[..len];
        if Request::direction(packet).is_none() {
            continue;
        }
        let request = match Request::parse(packet, server.config.block_size) {
            Ok(request) => request,
            Err(error) => {
                let _ = listener.send_to(&error.packet(), peer).await;
                continue;
            }
        };
        // Every transfer uses its own TID, on the same local interface as the listener.
        let transfer = if sessions.len() < MAX_SESSIONS_PER_LISTENER {
            listener
                .local_addr()
                .and_then(|addr| socket((addr.ip(), EPHEMERAL_PORT).into()))
                .ok()
        } else {
            None
        };
        match transfer {
            Some(transfer) => {
                sessions.spawn(session::serve(
                    server.clone(),
                    transfer,
                    peer,
                    request,
                    shutdown.clone(),
                ));
            }
            None => {
                let _ = listener.send_to(&Error::Busy.packet(), peer).await;
            }
        }
    }
    drop(listener);
    // Network waits observe shutdown. Drain any in-progress file commits before returning.
    while sessions.join_next().await.is_some() {}
}
