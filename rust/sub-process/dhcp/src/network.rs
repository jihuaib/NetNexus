use crate::{
    config::Config,
    interfaces::{self, Interfaces},
    lease::{Address, Pool},
    server, v4, v6,
};
use netnexus_wire::network::ethernet::MAC_LEN;
use serde_json::Value;
use socket2::{Domain, Socket, Type};
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::UdpSocket,
    sync::{broadcast, Mutex},
    task::JoinSet,
    time::{interval, sleep, MissedTickBehavior},
};
use tracing::warn;

const UDP_BUFFER_BYTES: usize = u16::MAX as usize;
const LEASE_CHECK_INTERVAL: Duration = Duration::from_secs(60);
const RECEIVE_RETRY_DELAY: Duration = Duration::from_millis(100);

fn bind(address: SocketAddr) -> Result<UdpSocket, String> {
    fn open(address: SocketAddr) -> io::Result<UdpSocket> {
        let socket = Socket::new(Domain::for_address(address), Type::DGRAM, None)?;
        if address.is_ipv6() {
            socket.set_only_v6(true)?;
        } else if !address.ip().is_loopback() {
            socket.set_broadcast(true)?;
        }
        socket.set_nonblocking(true)?;
        socket.bind(&address.into())?;
        UdpSocket::from_std(socket.into())
    }
    open(address).map_err(|err| {
        let hint = match err.kind() {
            io::ErrorKind::AddrInUse => "端口已被占用，可修改监听端口后重试",
            io::ErrorKind::PermissionDenied => "监听权限不足，请更换端口或检查服务权限",
            _ => "无法监听",
        };
        format!("DHCP 服务器启动失败，UDP {address} {hint} ({err})")
    })
}

fn bind_v6(
    port: u16,
    loopback: bool,
    interfaces: &Interfaces,
) -> Result<(UdpSocket, Vec<u8>), String> {
    let ip = if loopback {
        Ipv6Addr::LOCALHOST
    } else {
        Ipv6Addr::UNSPECIFIED
    };
    let socket = bind((ip, port).into())?;
    for &index in &interfaces.ipv6 {
        if let Err(err) = socket.join_multicast_v6(&v6::ALL_SERVERS, index) {
            warn!(%err, index, "DHCPv6 加入多播组失败");
        }
    }
    let mut mac = [0; MAC_LEN];
    getrandom::fill(&mut mac).map_err(|_| "DHCPv6 服务器标识生成失败".to_owned())?;
    Ok((socket, v6::server_duid(mac)))
}

type SharedPool<A> = Arc<Mutex<Pool<A>>>;

pub(crate) struct Runtime {
    pub server_ip: Ipv4Addr,
    pub server_port: u16,
    pub v6_port: Option<u16>,
    pub v6_error: Option<String>,
    pub v4: SharedPool<Ipv4Addr>,
    pub v6: Option<SharedPool<Ipv6Addr>>,
    tasks: JoinSet<()>,
}

impl Runtime {
    pub fn start(
        mut config: Config,
        loopback: bool,
        events: &broadcast::Sender<Value>,
    ) -> Result<Self, String> {
        let address = if loopback {
            Ipv4Addr::LOCALHOST
        } else {
            Ipv4Addr::UNSPECIFIED
        };
        let socket = bind((address, config.server_port).into())?;
        let interfaces = if loopback {
            Interfaces::default()
        } else {
            interfaces::discover()
        };
        let server_ip = config
            .server_ip
            .or(interfaces.ipv4)
            .unwrap_or(Ipv4Addr::LOCALHOST);
        let mut active = Self {
            server_ip,
            server_port: config.server_port,
            v6_port: None,
            v6_error: None,
            v4: Arc::new(Mutex::new(Pool::new(
                config.pool_start,
                config.pool_end,
                config.lease_time,
                events,
            ))),
            v6: None,
            tasks: JoinSet::new(),
        };
        let optional = config.v6.take();
        active.tasks.spawn(receive(
            socket,
            active.v4.clone(),
            move |input, mut peer, pool| {
                let request = v4::Request::parse(input)?;
                // Never send a local simulation onto the LAN. Keep the source
                // port so both standard clients and high-port clients work.
                if !loopback && !peer.ip().is_loopback() && request.broadcast {
                    peer.set_ip(Ipv4Addr::BROADCAST.into());
                }
                let response = server::handle_v4(request, server_ip, &config, pool)?;
                Some((response, peer))
            },
        ));

        // IPv6 is optional. A bind failure must leave the primary socket live.
        if let Some(v6) = optional {
            match bind_v6(v6.server_port, loopback, &interfaces) {
                Ok((socket, duid)) => {
                    let pool = Arc::new(Mutex::new(Pool::new(
                        v6.pool_start,
                        v6.pool_end,
                        v6.valid_lifetime,
                        events,
                    )));
                    active.v6 = Some(pool.clone());
                    active.v6_port = Some(v6.server_port);
                    active
                        .tasks
                        .spawn(receive(socket, pool, move |input, peer, pool| {
                            let request = v6::Request::parse(input)?;
                            let response = server::handle_v6(request, &duid, &v6, pool)?;
                            Some((response, peer))
                        }));
                }
                Err(error) => {
                    warn!(%error, "DHCPv6 启动失败，DHCPv4 继续运行");
                    active.v6_error = Some(error);
                }
            }
        }
        Ok(active)
    }

    pub async fn stop(mut self) {
        self.tasks.shutdown().await;
    }
}

async fn receive<A: Address>(
    socket: UdpSocket,
    pool: SharedPool<A>,
    respond: impl Fn(&[u8], SocketAddr, &mut Pool<A>) -> Option<(Vec<u8>, SocketAddr)>,
) {
    let mut buffer = vec![0; UDP_BUFFER_BYTES];
    let mut check = interval(LEASE_CHECK_INTERVAL);
    check.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = check.tick() => pool.lock().await.expire(),
            result = socket.recv_from(&mut buffer) => {
                let (size, peer) = match result {
                    Ok(packet) => packet,
                    Err(err) => {
                        warn!(%err, "DHCP 接收失败");
                        sleep(RECEIVE_RETRY_DELAY).await;
                        continue;
                    }
                };
                let reply = respond(&buffer[..size], peer, &mut *pool.lock().await);
                if let Some((packet, target)) = reply {
                    if let Err(err) = socket.send_to(&packet, target).await {
                        warn!(%err, %target, "DHCP 发送响应失败");
                    }
                }
            }
        }
    }
}
