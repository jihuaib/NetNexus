//! FTP control and data connections owned by one service instance.
mod data;
mod replies;
mod session;

use netnexus_transfer_fs::Root;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use socket2::{Domain, Socket, Type};
use std::{
    collections::BTreeMap,
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{broadcast, watch, Mutex as AsyncMutex},
    task::JoinSet,
    time::sleep,
};
use zeroize::Zeroizing;

const MIN_LISTEN_PORT: u16 = 1;
const DEFAULT_PORT: u16 = 21;
const MAX_CREDENTIAL_BYTES: usize = 4096;
const EVENT_CAPACITY: usize = 256;
const DUAL_STACK_LISTENERS: usize = 2;
const LISTEN_BACKLOG: i32 = 128;
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(100);
const MAX_CLIENTS_PER_LISTENER: usize = 64;
/// Event identifiers shared by the worker and host.
pub mod event {
    pub const CLIENT_EVENT: u8 = 1;
    pub const SERVER_STATUS: u8 = 2;
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub port: u16,
}

impl Default for Config {
    fn default() -> Self {
        Self { port: DEFAULT_PORT }
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.port < MIN_LISTEN_PORT {
            return Err(format!(
                "FTP 监听端口范围应为 {MIN_LISTEN_PORT}-{}",
                u16::MAX
            ));
        }
        Ok(())
    }
}

/// Only the selected user is active, independently of the saved user list.
pub struct User {
    pub username: String,
    pub password: String,
    pub root_dir: String,
}

impl User {
    pub fn validate(&self) -> Result<(), String> {
        if !Path::new(&self.root_dir).is_absolute() || self.root_dir.contains('\0') {
            return Err("请配置有效的 FTP 根目录绝对路径".into());
        }
        for field in [&self.username, &self.password] {
            if field.trim().is_empty()
                || field.contains(['\r', '\n', '\0'])
                || field.len() > MAX_CREDENTIAL_BYTES
            {
                return Err("FTP 用户名或密码无效".into());
            }
        }
        Ok(())
    }
}

struct Server {
    username: String,
    password: Zeroizing<String>,
    root: Root,
    clients: Mutex<BTreeMap<(SocketAddr, SocketAddr), Value>>,
    events: broadcast::Sender<Value>,
}

struct Active {
    config: Config,
    root_dir: String,
    server: Arc<Server>,
    ipv6: bool,
    shutdown: watch::Sender<()>,
    tasks: JoinSet<()>,
}

pub struct Ftp {
    active: Arc<AsyncMutex<Option<Active>>>,
    events: broadcast::Sender<Value>,
    loopback: bool,
}

impl Ftp {
    pub fn new(loopback: bool) -> Self {
        Self {
            active: Arc::default(),
            events: broadcast::channel(EVENT_CAPACITY).0,
            loopback,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    pub async fn start(&self, config: Config, user: User) -> Result<(), String> {
        config.validate()?;
        user.validate()?;
        let root = Root::open(&user.root_dir)
            .await
            .map_err(|_| "FTP 根目录不可用")?;
        self.start_in(config, user, root).await
    }

    /// Serve the exact directory handle authorized by the service.
    pub async fn start_in(&self, config: Config, user: User, root: Root) -> Result<(), String> {
        config.validate()?;
        user.validate()?;
        let password = Zeroizing::new(user.password);
        let mut active = self.active.lock().await;
        if active.is_some() {
            return Err("FTP 服务器已经启动".into());
        }
        let server = Arc::new(Server {
            username: user.username,
            password,
            root,
            clients: Mutex::default(),
            events: self.events.clone(),
        });

        let port = config.port;
        let (v4, v6) = if self.loopback {
            (Ipv4Addr::LOCALHOST, Ipv6Addr::LOCALHOST)
        } else {
            (Ipv4Addr::UNSPECIFIED, Ipv6Addr::UNSPECIFIED)
        };
        let primary = listen((v4, port).into()).map_err(|error| {
            let hint = match error.kind() {
                io::ErrorKind::AddrInUse => "端口已被占用",
                io::ErrorKind::PermissionDenied => "监听权限不足",
                _ => "无法监听",
            };
            format!("FTP服务器启动失败，TCP {port} {hint} ({error})")
        })?;
        let mut listeners = vec![primary];
        match listen((v6, port).into()) {
            Ok(listener) => listeners.push(listener),
            Err(error) => tracing::warn!(%error, port, "FTP IPv6 listener unavailable"),
        }

        let (shutdown, _) = watch::channel(());
        let ipv6 = listeners.len() == DUAL_STACK_LISTENERS;
        let mut tasks = JoinSet::new();
        let _ = self.events.send(json!({
            "type": event::SERVER_STATUS, "data": {"status":"running", "port":port}
        }));
        for listener in listeners {
            tasks.spawn(accept(listener, server.clone(), shutdown.subscribe()));
        }
        *active = Some(Active {
            config,
            root_dir: user.root_dir,
            server,
            ipv6,
            shutdown,
            tasks,
        });
        Ok(())
    }

    pub async fn stop(&self) -> Result<(), String> {
        let mut active = self.active.clone().lock_owned().await;
        let Some(mut runtime) = active.take() else {
            return Err("FTP 服务器未启动".into());
        };
        // Keep the lifecycle lock until all control and data sockets have closed,
        // even if the caller disconnects during shutdown.
        tokio::spawn(async move {
            let _ = runtime.shutdown.send(());
            while let Some(result) = runtime.tasks.join_next().await {
                if let Err(error) = result {
                    tracing::warn!(%error, "FTP listener stopped unexpectedly");
                }
            }
            let _ = runtime.server.events.send(json!({
                "type": event::SERVER_STATUS, "data": {"status":"stopped", "port":runtime.config.port}
            }));
            drop(active);
        })
        .await
        .map_err(|error| format!("FTP 服务器停止失败，{error}"))
    }

    pub async fn snapshot(&self) -> Value {
        let guard = self.active.lock().await;
        let active = guard.as_ref();
        json!({
            "running": active.is_some(),
            "status": if active.is_some() { "running" } else { "stopped" },
            "config": active.map(|runtime| &runtime.config),
            "username": active.map(|runtime| &runtime.server.username),
            "rootDir": active.map(|runtime| &runtime.root_dir),
            "ipv6": active.is_some_and(|runtime| runtime.ipv6)
        })
    }

    pub async fn clients(&self) -> Value {
        let active = self.active.lock().await;
        match active.as_ref() {
            Some(runtime) => Value::Array(
                runtime
                    .server
                    .clients
                    .lock()
                    .unwrap()
                    .values()
                    .cloned()
                    .collect(),
            ),
            None => json!([]),
        }
    }
}

fn listen(address: SocketAddr) -> io::Result<TcpListener> {
    let socket = Socket::new(Domain::for_address(address), Type::STREAM, None)?;
    if address.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    socket.listen(LISTEN_BACKLOG)?;
    TcpListener::from_std(socket.into())
}

async fn accept(listener: TcpListener, server: Arc<Server>, mut shutdown: watch::Receiver<()>) {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            Some(result) = clients.join_next(), if !clients.is_empty() => {
                if let Err(error) = result {
                    tracing::warn!(%error, "FTP client task exited unexpectedly");
                }
            }
            result = listener.accept(), if clients.len() < MAX_CLIENTS_PER_LISTENER => {
                match result {
                    Ok((stream, peer)) => {
                        clients.spawn(session::serve(stream, peer, server.clone()));
                    }
                    Err(error) => {
                        tracing::warn!(%error, "FTP accept failed");
                        sleep(ACCEPT_RETRY_DELAY).await;
                    }
                }
            }
        }
    }
    drop(listener);
    clients.shutdown().await;
}
