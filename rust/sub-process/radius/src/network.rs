use crate::{config::Config, engine::Engine, wire::*};
use serde_json::{json, Value};
use socket2::{Domain, Socket, Type};
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{net::UdpSocket, sync::Mutex, task::JoinSet, time::sleep};

const UDP_BUFFER_BYTES: usize = u16::MAX as usize;
const RETRY_DELAY: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub enum Service {
    Auth,
    Accounting,
    DynamicAuth,
}

impl Service {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::Accounting => "accounting",
            Self::DynamicAuth => "dynamic-auth",
        }
    }

    pub fn accepts(self, code: u8) -> bool {
        matches!(
            (self, code),
            (Self::Auth, ACCESS_REQUEST)
                | (Self::Accounting, ACCOUNTING_REQUEST)
                | (Self::DynamicAuth, COA_REQUEST | DISCONNECT_REQUEST)
        )
    }
}

pub struct Listeners(Vec<(Service, UdpSocket)>);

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
    // Acquire all mandatory sockets before spawning any receiver, so partial
    // startup cannot leak sockets or admit requests.
    pub fn bind(config: &Config, loopback: bool) -> Result<(Self, Value), String> {
        let cfg = &config.settings;
        let v4 = if loopback {
            Ipv4Addr::LOCALHOST
        } else {
            cfg.bind_address
        };
        let v6 = if loopback {
            Ipv6Addr::LOCALHOST
        } else {
            cfg.bind_address6
        };
        let mut status = json!({
            "status":"running", "running":true, "requestCount":0, "sessionCount":0,
            "lastRequestAt":"-", "lastClient":"-",
            "enableAuth":cfg.enable_auth, "enableAccounting":cfg.enable_accounting,
            "enableDynamicAuth":cfg.enable_dynamic_auth, "enableIpv6":false,
            "authPort":cfg.auth_port, "accountingPort":cfg.accounting_port, "coaPort":cfg.coa_port,
            "authPort6":null, "accountingPort6":null, "coaPort6":null
        });
        let mut sockets = Vec::new();
        for (service, enabled, port, field) in [
            (Service::Auth, cfg.enable_auth, cfg.auth_port, "authPort6"),
            (
                Service::Accounting,
                cfg.enable_accounting,
                cfg.accounting_port,
                "accountingPort6",
            ),
            (
                Service::DynamicAuth,
                cfg.enable_dynamic_auth,
                cfg.coa_port,
                "coaPort6",
            ),
        ] {
            if !enabled {
                continue;
            }
            let socket =
                bind((v4, port).into()).map_err(|e| format!("RADIUS 无法监听 UDP {port} ({e})"))?;
            sockets.push((service, socket));
            if cfg.enable_ipv6 {
                match bind((v6, port).into()) {
                    Ok(socket) => {
                        sockets.push((service, socket));
                        status[field] = json!(port);
                        status["enableIpv6"] = json!(true);
                    }
                    Err(error) => tracing::warn!(%error,port,"RADIUS IPv6 监听失败，继续使用 IPv4"),
                }
            }
        }
        Ok((Self(sockets), status))
    }

    pub fn run(self, engine: &Arc<Mutex<Engine>>) -> JoinSet<()> {
        let mut tasks = JoinSet::new();
        for (service, socket) in self.0 {
            tasks.spawn(receive(service, socket, engine.clone()));
        }
        tasks
    }
}

async fn receive(service: Service, socket: UdpSocket, engine: Arc<Mutex<Engine>>) {
    let mut buffer = vec![0; UDP_BUFFER_BYTES];
    loop {
        match socket.recv_from(&mut buffer).await {
            Ok((size, peer)) => {
                let reply = engine.lock().await.process(service, peer, &buffer[..size]);
                if let Some(bytes) = reply {
                    if let Err(error) = socket.send_to(&bytes, peer).await {
                        tracing::warn!(%error,"RADIUS 响应发送失败");
                    }
                }
            }
            Err(error) => {
                tracing::warn!(%error,"RADIUS UDP 接收失败");
                sleep(RETRY_DELAY).await;
            }
        }
    }
}
