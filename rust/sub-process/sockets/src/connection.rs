mod tcp;
mod udp;

use crate::{
    command::{Options, Write},
    Events,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

const WRITE_QUEUE_CAPACITY: usize = 1;
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
pub enum Protocol {
    Tcp,
    Udp,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    id: String,
    host: String,
    port: u16,
    timeout: u64,
    requested_local_port: u16,
    local_address: Option<String>,
    local_port: Option<u16>,
    remote_address: Option<String>,
    remote_port: Option<u16>,
    state: &'static str,
    message: String,
    last_error: Option<String>,
    bytes_sent: u64,
    bytes_received: u64,
    seq: u64,
}

struct Socket {
    protocol: Protocol,
    events: Events,
    cursor: Arc<AtomicU64>,
    status: Mutex<Status>,
}

fn next_sequence(cursor: &AtomicU64) -> u64 {
    cursor.fetch_add(1, Ordering::Relaxed) + 1
}

impl Socket {
    fn change(&self, state: &'static str, message: &str, address: Option<SocketAddr>) {
        let mut status = self.status.lock().unwrap();
        status.state = state;
        status.message = message.into();
        if state == "error" {
            // A reconnect may only see the final closed snapshot.
            status.last_error = Some(message.into());
        }
        status.seq = next_sequence(&self.cursor);
        let event = match self.protocol {
            Protocol::Tcp => {
                if let Some(addr) = address {
                    status.remote_address = Some(addr.ip().to_string());
                    status.remote_port = Some(addr.port());
                }
                "tools:tcpStateChange"
            }
            Protocol::Udp => {
                if let Some(addr) = address {
                    status.local_address = Some(addr.ip().to_string());
                    status.local_port = Some(addr.port());
                }
                "tools:udpStateChange"
            }
        };
        self.events
            .send(json!({"type":event,"seq":status.seq,"data":*status}));
    }

    fn received(&self, bytes: &[u8], source: Option<SocketAddr>) {
        let mut status = self.status.lock().unwrap();
        status.bytes_received += bytes.len() as u64;
        status.seq = next_sequence(&self.cursor);
        if !self.events.subscribed() {
            return;
        }
        let mut data = json!({
            "id": status.id,
            "dataHex": hex::encode(bytes),
            "dataText": String::from_utf8_lossy(bytes),
            "length": bytes.len(),
            "totalReceived": status.bytes_received,
        });
        let event = if let Some(addr) = source {
            data["sourceAddress"] = json!(addr.ip().to_string());
            data["sourcePort"] = json!(addr.port());
            "tools:udpData"
        } else {
            "tools:tcpData"
        };
        self.events
            .send(json!({"type":event,"seq":status.seq,"data":data}));
    }

    fn sent(&self, length: usize) -> Value {
        let mut status = self.status.lock().unwrap();
        status.bytes_sent += length as u64;
        status.seq = next_sequence(&self.cursor);
        json!({"id":status.id,"length":length,"bytesSent":status.bytes_sent})
    }
}

pub struct Connection {
    socket: Arc<Socket>,
    pub writer: mpsc::Sender<Write>,
    pub task: JoinHandle<()>,
    stop: Option<oneshot::Sender<()>>,
}

impl Connection {
    pub fn open(
        protocol: Protocol,
        options: Options,
        events: Events,
        cursor: Arc<AtomicU64>,
    ) -> (Self, Value) {
        let (name, state, message) = match protocol {
            Protocol::Tcp => ("tcp", "connecting", "正在连接"),
            Protocol::Udp => ("udp", "opening", "正在打开"),
        };
        let seq = next_sequence(&cursor);
        let socket = Arc::new(Socket {
            protocol,
            events,
            cursor,
            status: Mutex::new(Status {
                id: format!("{name}-{seq}"),
                host: options.host.clone(),
                port: options.port,
                timeout: options.connect_timeout_ms(),
                requested_local_port: options.bind_port(),
                local_address: None,
                local_port: None,
                remote_address: None,
                remote_port: None,
                state,
                message: String::new(),
                last_error: None,
                bytes_sent: 0,
                bytes_received: 0,
                seq,
            }),
        });
        socket.change(state, message, None);
        // A local peer may already have failed before the request returns. Always
        // acknowledge the opening state, so later events (including errors) take precedence.
        let initial = json!(*socket.status.lock().unwrap());
        let (writer, mut rx) = mpsc::channel(WRITE_QUEUE_CAPACITY);
        let (stop, cancel) = oneshot::channel();
        let worker = socket.clone();
        let task = tokio::spawn(async move {
            let run = async {
                match protocol {
                    Protocol::Tcp => worker.tcp(options, &mut rx).await,
                    Protocol::Udp => worker.udp(options, &mut rx).await,
                }
            };
            let result = tokio::select! {
                _ = cancel => Ok(()),
                result = run => result,
            };
            if let Err(error) = result {
                worker.change("error", &error.to_string(), None);
            }
            worker.change("closed", "连接已关闭", None);
            drop(rx);
        });
        (
            Self {
                socket,
                writer,
                task,
                stop: Some(stop),
            },
            initial,
        )
    }

    pub fn running(&self) -> bool {
        !self.writer.is_closed()
    }

    pub fn matches(&self, id: &str) -> bool {
        self.running() && self.socket.status.lock().unwrap().id == id
    }

    pub fn ready(&self) -> bool {
        self.stop.is_some()
            && matches!(
                self.socket.status.lock().unwrap().state,
                "connected" | "listening"
            )
    }

    pub fn snapshot(&self) -> Value {
        json!(*self.socket.status.lock().unwrap())
    }

    pub fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}
