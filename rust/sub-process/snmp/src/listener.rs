//! Socket ownership and batched delivery are independent of manager requests.
use crate::{history::History, trap_event, TRAP_ERROR};
use netnexus_snmp_codec::{Receiver, MAX_DATAGRAM};
use serde_json::{json, Value};
use socket2::{Domain, Socket, Type};
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::UdpSocket,
    sync::{broadcast, Mutex, Notify},
    task::JoinSet,
    time::sleep,
};
use zeroize::Zeroizing;

const BATCH_INTERVAL: Duration = Duration::from_secs(1);
const RETRY_DELAY: Duration = Duration::from_millis(100);

pub struct Listeners(Vec<(UdpSocket, SocketAddr)>);

fn bind(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::for_address(address), Type::DGRAM, None)?;
    if address.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    UdpSocket::from_std(socket.into())
}

impl Listeners {
    pub fn bind(port: u16, loopback: bool) -> Result<Self, String> {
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
        let mut sockets = Vec::new();
        for address in [SocketAddr::from((v4, port)), SocketAddr::from((v6, port))] {
            match bind(address) {
                Ok(socket) => sockets.push((socket, address)),
                Err(error)
                    if address.is_ipv6()
                        && matches!(
                            error.kind(),
                            io::ErrorKind::AddrNotAvailable | io::ErrorKind::Unsupported
                        ) => {}
                Err(error) => return Err(format!("SNMP Trap 无法监听 UDP {address} ({error})")),
            }
        }
        Ok(Self(sockets))
    }

    pub fn run(
        self,
        receiver: &Arc<Receiver>,
        history: &Arc<Mutex<History>>,
        events: &broadcast::Sender<Value>,
    ) -> JoinSet<()> {
        let mut tasks = JoinSet::new();
        let pending = Arc::new(Notify::new());
        for (socket, address) in self.0 {
            tasks.spawn(receive(
                socket,
                address,
                receiver.clone(),
                history.clone(),
                events.clone(),
                pending.clone(),
            ));
        }
        let history = history.clone();
        tasks.spawn(async move {
            loop {
                pending.notified().await;
                sleep(BATCH_INTERVAL).await;
                history.lock().await.flush();
            }
        });
        tasks
    }
}

fn error_event(events: &broadcast::Sender<Value>, peer: Option<SocketAddr>, message: &str) {
    trap_event(
        events,
        TRAP_ERROR,
        json!({
            "error":message,
            "sourceIp":peer.map(|a|a.ip()),
            "sourcePort":peer.map(|a|a.port()),
        }),
    );
}

async fn receive(
    socket: UdpSocket,
    local: SocketAddr,
    receiver: Arc<Receiver>,
    history: Arc<Mutex<History>>,
    events: broadcast::Sender<Value>,
    pending: Arc<Notify>,
) {
    let mut buffer = Zeroizing::new(vec![0; MAX_DATAGRAM]);
    loop {
        let (size, peer) = match socket.recv_from(&mut buffer).await {
            Ok(result) => result,
            Err(error) => {
                error_event(&events, None, &format!("SNMP Trap 接收失败: {error}"));
                sleep(RETRY_DELAY).await;
                continue;
            }
        };
        let notification = match receiver.receive(&buffer[..size], local, peer) {
            Ok(value) => value,
            Err(error) => {
                error_event(&events, Some(peer), &error.to_string());
                continue;
            }
        };
        if let Some(trap) = notification.trap {
            if history.lock().await.record(trap, peer) {
                pending.notify_one();
            }
        }
        // Discovery and Inform responses must use the same UDP endpoint.
        if let Some(bytes) = notification.reply {
            if let Err(error) = socket.send_to(&bytes, peer).await {
                error_event(&events, Some(peer), &format!("SNMP 响应发送失败: {error}"));
            }
        }
    }
}
