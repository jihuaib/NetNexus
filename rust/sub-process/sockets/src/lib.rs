//! One TCP client and one UDP socket per operator. A WebSocket is only a
//! subscriber: brief transport outages must not tear down an active socket.
mod command;
mod connection;

use connection::{Connection, Protocol};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    sync::{broadcast, oneshot},
    task::JoinHandle,
    time::{sleep, Instant},
};

const MAX_SESSIONS: usize = 128;
const CLOSED_CHANNEL_CAPACITY: usize = 1;
const SESSION_EVENT_CAPACITY: usize = 16;
const CLEANUP_INTERVAL: Duration = Duration::from_secs(5);
const RECONNECT_GRACE: Duration = Duration::from_secs(60);
/// Renew the operator lease three times per reconnect window.
pub const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(RECONNECT_GRACE.as_secs() / 3);

// Reserve a separate range for each worker lifetime. The boundary also identifies
// the empty snapshot after a crash, so old connection IDs cannot reach a new socket.
pub const GENERATION_SPAN: u64 = 1 << 40;

type Forward = Arc<dyn Fn(u128, Value) + Send + Sync>;

enum Events {
    Local(broadcast::Sender<Value>),
    Forward(u128, Forward),
}

impl Events {
    fn subscribed(&self) -> bool {
        match self {
            Self::Local(events) => events.receiver_count() > 0,
            Self::Forward(..) => true,
        }
    }

    fn send(&self, frame: Value) {
        match self {
            Self::Local(events) => {
                let _ = events.send(frame);
            }
            Self::Forward(owner, forward) => forward(*owner, frame),
        }
    }
}

struct Session {
    events: broadcast::Sender<Value>,
    last_active: Instant,
    tcp: Option<Connection>,
    udp: Option<Connection>,
}

impl Session {
    fn slot(&mut self, protocol: Protocol) -> &mut Option<Connection> {
        match protocol {
            Protocol::Tcp => &mut self.tcp,
            Protocol::Udp => &mut self.udp,
        }
    }
}

#[derive(Default)]
struct Registry {
    stopping: bool,
    sessions: HashMap<u128, Session>,
}

impl Registry {
    fn session(&mut self, owner: u128) -> Result<&mut Session, String> {
        if self.stopping {
            return Err("正在退出".into());
        }
        if self.sessions.len() >= MAX_SESSIONS && !self.sessions.contains_key(&owner) {
            return Err("网络工具会话过多".into());
        }
        let session = self.sessions.entry(owner).or_insert_with(|| Session {
            events: broadcast::channel(SESSION_EVENT_CAPACITY).0,
            last_active: Instant::now(),
            tcp: None,
            udp: None,
        });
        session.last_active = Instant::now();
        Ok(session)
    }
}

pub struct SocketTools {
    registry: Arc<Mutex<Registry>>,
    sequence: Arc<AtomicU64>,
    cleanup: JoinHandle<()>,
    forward: Option<Forward>,
}

impl Default for SocketTools {
    fn default() -> Self {
        Self::new()
    }
}

impl SocketTools {
    pub fn new() -> Self {
        Self::build(0, None)
    }

    pub fn with_events(
        generation: u64,
        forward: impl Fn(u128, Value) + Send + Sync + 'static,
    ) -> Self {
        let base = generation.saturating_sub(1) * GENERATION_SPAN;
        Self::build(base, Some(Arc::new(forward)))
    }

    fn build(base: u64, forward: Option<Forward>) -> Self {
        let registry = Arc::new(Mutex::new(Registry::default()));
        let sequence = Arc::new(AtomicU64::new(base));
        let sessions = registry.clone();
        let cursor = sequence.clone();
        let cleanup = tokio::spawn(async move {
            loop {
                sleep(CLEANUP_INTERVAL).await;
                sessions.lock().unwrap().sessions.retain(|_, session| {
                    if session.events.receiver_count() > 0 {
                        session.last_active = Instant::now();
                    } else if session.last_active.elapsed() >= RECONNECT_GRACE {
                        // Dropping the session cancels both workers via their stop channels.
                        cursor.fetch_add(1, Ordering::Relaxed);
                        return false;
                    }
                    true
                });
            }
        });
        Self {
            registry,
            sequence,
            cleanup,
            forward,
        }
    }

    pub fn running(&self) -> bool {
        self.registry
            .lock()
            .unwrap()
            .sessions
            .values()
            .any(|s| s.tcp.iter().chain(&s.udp).any(Connection::running))
    }

    pub fn subscribe(&self, owner: u128) -> broadcast::Receiver<Value> {
        match self.registry.lock().unwrap().session(owner) {
            Ok(session) => session.events.subscribe(),
            Err(_) => broadcast::channel(CLOSED_CHANNEL_CAPACITY).1,
        }
    }

    /// Only deliver to existing subscribers. A worker event cannot create an
    /// owner, keep its lease alive, or broadcast a payload to other sessions.
    pub fn relay(&self, owner: u128, frame: Value) {
        if let Some(session) = self.registry.lock().unwrap().sessions.get(&owner) {
            let _ = session.events.send(frame);
        }
    }

    pub fn resync(&self) {
        for session in self.registry.lock().unwrap().sessions.values() {
            let _ = session.events.send(json!({"type":"resync"}));
        }
    }

    pub fn snapshot(&self, owner: u128) -> Value {
        let mut registry = self.registry.lock().unwrap();
        // A polling client can keep an existing socket alive without a subscription.
        let session = registry.sessions.get_mut(&owner).map(|s| {
            s.last_active = Instant::now();
            &*s
        });
        // Read the cursor first: a concurrent event must never be masked by an older snapshot.
        let seq = self.sequence.load(Ordering::Relaxed);
        json!({
            "seq": seq,
            "tcp": session.and_then(|s| s.tcp.as_ref()).map(Connection::snapshot),
            "udp": session.and_then(|s| s.udp.as_ref()).map(Connection::snapshot)
        })
    }

    pub async fn request(&self, owner: u128, action: &str, input: Value) -> Result<Value, String> {
        let protocol = match action {
            "tcpConnect" | "tcpSend" | "tcpClose" => Protocol::Tcp,
            "udpOpen" | "udpSend" | "udpClose" => Protocol::Udp,
            _ => return Err("不支持的网络工具操作".into()),
        };
        if matches!(action, "tcpConnect" | "udpOpen") {
            let options = command::Options::parse(input)?;
            let mut registry = self.registry.lock().unwrap();
            let session = registry.session(owner)?;
            let events = match &self.forward {
                Some(forward) => Events::Forward(owner, forward.clone()),
                None => Events::Local(session.events.clone()),
            };
            let slot = session.slot(protocol);
            if slot.as_ref().is_some_and(Connection::running) {
                return Err("请先关闭当前连接".into());
            }
            let (connection, snapshot) =
                Connection::open(protocol, options, events, self.sequence.clone());
            *slot = Some(connection);
            return Ok(snapshot);
        }

        let id = input["id"].as_str().ok_or("缺少连接 ID")?.to_owned();
        let closing = matches!(action, "tcpClose" | "udpClose");
        let writer = {
            let mut registry = self.registry.lock().unwrap();
            let connection = registry.sessions.get_mut(&owner).and_then(|session| {
                session.last_active = Instant::now();
                session.slot(protocol).as_mut().filter(|c| c.matches(&id))
            });
            match connection {
                Some(conn) => {
                    if closing {
                        conn.stop();
                    } else if !conn.ready() {
                        return Err("连接尚未就绪".into());
                    }
                    conn.writer.clone()
                }
                None if closing => return Ok(json!({"id":id,"closed":false})),
                None => return Err("连接不存在或已关闭".into()),
            }
        };
        if closing {
            // rx is dropped after the socket itself, so callers can immediately rebind.
            writer.closed().await;
            return Ok(json!({"id":id,"closed":true}));
        }
        let (reply, result) = oneshot::channel();
        let write = command::Write::parse(input, reply)?;
        writer
            .try_send(write)
            .map_err(|_| "发送队列已满或连接已关闭")?;
        result.await.map_err(|_| "连接已关闭")?
    }

    pub async fn shutdown(&self) {
        self.cleanup.abort();
        let sessions = {
            let mut registry = self.registry.lock().unwrap();
            registry.stopping = true;
            std::mem::take(&mut registry.sessions)
        };
        for session in sessions.into_values() {
            for mut conn in session.tcp.into_iter().chain(session.udp) {
                conn.stop();
                let _ = conn.task.await;
            }
        }
    }
}

impl Drop for SocketTools {
    fn drop(&mut self) {
        self.cleanup.abort();
    }
}
