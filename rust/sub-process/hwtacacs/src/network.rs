use crate::{
    auth::{Conversation, MAX_PENDING},
    config::{Access, Config},
    history::{Decision, History},
    wire::{self, Header, PacketType, Request, HEADER_BYTES},
};
use serde_json::{json, Value};
use socket2::{Domain, Socket, Type};
use std::{
    io,
    net::SocketAddr,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{broadcast, watch, Semaphore},
    task::JoinSet,
    time::{sleep, timeout},
};
use zeroize::Zeroizing;

const LISTEN_BACKLOG: i32 = 128;
const MAX_CLIENTS_PER_LISTENER: usize = 128;
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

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

fn bind_error(error: io::Error) -> String {
    let reason = match error.kind() {
        io::ErrorKind::AddrInUse => "TCP 端口已被占用",
        io::ErrorKind::PermissionDenied => "监听端口权限不足，请更换端口或检查服务权限",
        _ => "无法监听 TCP 端口",
    };
    format!("HWTACACS+ 服务器启动失败，{reason} ({error})")
}

struct Server {
    config: Config,
    access: Access,
    pending: Arc<Semaphore>,
    connections: AtomicUsize,
    history: Mutex<History>,
}

pub struct Runtime {
    server: Arc<Server>,
    ipv6: bool,
    shutdown: watch::Sender<()>,
    tasks: JoinSet<()>,
}

impl Runtime {
    pub fn start(
        mut config: Config,
        access: Access,
        events: &broadcast::Sender<Value>,
    ) -> Result<Self, String> {
        let primary = listen((config.bind_address, config.port).into()).map_err(bind_error)?;
        config.port = primary.local_addr().map_err(bind_error)?.port();
        let mut listeners = vec![primary];
        if config.enable_ipv6 {
            match listen((config.bind_address6, config.port).into()) {
                Ok(listener) => listeners.push(listener),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
                    ) =>
                {
                    return Err(bind_error(error));
                }
                Err(error) => tracing::warn!(%error, "HWTACACS+ IPv6 监听不可用"),
            }
        }
        let ipv6 = listeners
            .iter()
            .any(|l| l.local_addr().is_ok_and(|addr| addr.is_ipv6()));
        let history = Mutex::new(History::new(config.max_history, events.clone()));
        let server = Arc::new(Server {
            config,
            access,
            history,
            connections: AtomicUsize::default(),
            pending: Arc::new(Semaphore::new(MAX_PENDING)),
        });
        let (shutdown, _) = watch::channel(());
        let mut runtime = Self {
            server,
            ipv6,
            shutdown,
            tasks: JoinSet::new(),
        };
        // Publish a complete snapshot before any reader can emit a request.
        let _ = events.send(json!({"type": crate::SERVER_STATUS, "data": runtime.snapshot()}));
        for listener in listeners {
            runtime.tasks.spawn(accept(
                listener,
                runtime.server.clone(),
                runtime.shutdown.subscribe(),
            ));
        }
        tracing::info!(
            port = runtime.server.config.port,
            ipv6,
            "HWTACACS+ 服务器已启动"
        );
        Ok(runtime)
    }

    pub fn history(&self) -> std::sync::MutexGuard<'_, History> {
        self.server.history.lock().unwrap()
    }

    pub fn snapshot(&self) -> Value {
        let mut data = self.history().stats();
        let port = self.server.config.port;
        data["running"] = true.into();
        data["status"] = "running".into();
        data["port"] = port.into();
        data["port6"] = self.ipv6.then_some(port).into();
        data["connectionCount"] = self.server.connections.load(Ordering::Relaxed).into();
        data
    }

    pub async fn stop(mut self) {
        let _ = self.shutdown.send(());
        while let Some(result) = self.tasks.join_next().await {
            if let Err(error) = result {
                tracing::warn!(%error, "HWTACACS+ 监听任务异常退出");
            }
        }
        tracing::info!("HWTACACS+ 服务器已停止");
    }
}

async fn accept(listener: TcpListener, server: Arc<Server>, mut shutdown: watch::Receiver<()>) {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            Some(result) = clients.join_next(), if !clients.is_empty() => {
                if let Err(error) = result {
                    tracing::warn!(%error, "HWTACACS+ 客户端任务异常退出");
                }
            }
            accepted = listener.accept(), if clients.len() < MAX_CLIENTS_PER_LISTENER => {
                match accepted {
                    Ok((stream, peer)) => {
                        let server = server.clone();
                        clients.spawn(async move {
                            server.connections.fetch_add(1, Ordering::Relaxed);
                            server.serve(stream, peer).await;
                            server.connections.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                    Err(error) => {
                        tracing::warn!(%error, "HWTACACS+ 接收连接失败");
                        sleep(ACCEPT_RETRY).await;
                    }
                }
            }
        }
    }
    drop(listener);
    clients.shutdown().await;
}

// Reset the idle timer after every successful read, including partial headers.
async fn read(stream: &mut TcpStream, mut buffer: &mut [u8], idle: Duration) -> bool {
    while !buffer.is_empty() {
        match timeout(idle, stream.read(buffer)).await {
            Ok(Ok(n)) if n > 0 => buffer = &mut buffer[n..],
            _ => return false,
        }
    }
    true
}

impl Server {
    fn decide<'a>(
        &'a self,
        conversation: &mut Conversation,
        header: Header,
        body: &[u8],
    ) -> Result<(Request, Decision<'a>), &'static str> {
        header.check_request()?;
        conversation.expire(self.config.idle_timeout());
        if header.kind != PacketType::Authentication && conversation.contains(header.session) {
            return Err("HWTACACS+ 会话不能在认证期间改变类型");
        }
        match header.kind {
            PacketType::Authentication => {
                let (request, code, message) =
                    conversation.authenticate(header, body, &self.access, &self.pending)?;
                Ok((request, Decision::Authentication(code, message)))
            }
            PacketType::Authorization => {
                let request = wire::arguments(body).map_err(|_| "授权请求报文格式错误")?;
                let args = self.access.users.get(&request.user).and_then(|user| {
                    user.authorize(request.argument("service="), &request.command())
                });
                Ok((request, Decision::Authorization(args)))
            }
            PacketType::Accounting => {
                let (kind, request) = wire::accounting(body).map_err(|_| "计费请求报文格式错误")?;
                Ok((request, Decision::Accounting(kind)))
            }
        }
    }

    async fn serve(&self, mut stream: TcpStream, peer: SocketAddr) {
        let idle = self.config.idle_timeout();
        let secret = self
            .access
            .secret(peer.ip(), self.config.reject_unknown_clients);
        let mut single = None;
        let mut conversation = Conversation::default();
        let mut head = [0; HEADER_BYTES];
        let reject = |header, reason| {
            self.history
                .lock()
                .unwrap()
                .record(peer, header, Request::default(), reason);
        };
        while read(&mut stream, &mut head, idle).await {
            let header = match Header::parse(&head) {
                Ok(header) => header,
                Err(message) => {
                    reject(None, Decision::Error(message));
                    break;
                }
            };
            let mut body = Zeroizing::new(vec![0; header.length]);
            if !read(&mut stream, &mut body, idle).await {
                break;
            }
            let Some(secret) = secret else {
                reject(Some(header), Decision::Ignored);
                break;
            };
            if header.is_plain() && !self.config.allow_unencrypted {
                reject(Some(header), Decision::Rejected);
                break;
            }
            let single_connect = *single.get_or_insert(header.single_connect());
            header.crypt(&mut body, secret);
            let (request, decision) = self
                .decide(&mut conversation, header, &body)
                .unwrap_or_else(|message| (Request::default(), Decision::Error(message)));
            let reply = self
                .history
                .lock()
                .unwrap()
                .record(peer, Some(header), request, decision);
            let Some(reply) = reply else { break };
            let frame = header.reply(reply.body, secret, single_connect);
            if !matches!(timeout(idle, stream.write_all(&frame)).await, Ok(Ok(()))) {
                break;
            }
            if !reply.pending && !single_connect {
                break;
            }
        }
    }
}
