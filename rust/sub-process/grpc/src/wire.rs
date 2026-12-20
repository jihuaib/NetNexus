//! Dynamic gRPC over HTTP/2. A server and independent client calls share
//! only the history and event stream, not the lifetime of a monitor window.
mod client;
mod history;
mod incoming;
mod protocol;
mod server;
mod tls;

pub use protocol::sensitive;

use crate::registry::{method_kind, method_path, Registry};
use anyhow::{anyhow, bail, ensure, Result};
use bytes::Bytes;
use history::State;
use prost_reflect::{MessageDescriptor, MethodDescriptor};
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{broadcast, mpsc, Mutex as AsyncMutex};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

pub const DEFAULT_HOST: &str = "0.0.0.0";
pub const DEFAULT_PORT: u16 = 57400;
pub const DEFAULT_TARGET: &str = "127.0.0.1:57400";
pub const DEFAULT_DEADLINE_MS: u64 = 10_000;
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

const MIN_MESSAGE_LIMIT: usize = 1024;
const MAX_MESSAGE_LIMIT: usize = 1024 * 1024 * 1024;
const SEND_QUEUE_DEPTH: usize = 16;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);

type Shared = Arc<Mutex<State>>;

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default().trim()
}

fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| text(v).parse().ok())
}

fn message_limit(input: &Value) -> Result<usize> {
    let limit = match &input["maxMessageBytes"] {
        Value::Null => DEFAULT_MAX_MESSAGE_BYTES,
        v => usize::try_from(number(v).ok_or_else(|| anyhow!("最大消息长度无效"))?)?,
    };
    ensure!(
        (MIN_MESSAGE_LIMIT..=MAX_MESSAGE_LIMIT).contains(&limit),
        "最大消息长度范围应为 1KB-1GB"
    );
    Ok(limit)
}

fn message(input: &Value) -> Value {
    input
        .get("message")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}))
}

#[derive(Clone)]
struct Endpoint {
    registry: Arc<Registry>,
    method: MethodDescriptor,
    peer: String,
    call: Option<u64>,
    stream: Option<u64>,
    limit: usize,
}

impl Endpoint {
    fn message_type(&self, sent: bool) -> MessageDescriptor {
        // Clients send requests and servers send responses.
        if self.call.is_some() == sent {
            self.method.input()
        } else {
            self.method.output()
        }
    }
    fn encode(&self, object: &Value) -> Result<Bytes> {
        let descriptor = self.message_type(true);
        let bytes = self.registry.encode(descriptor.full_name(), object)?;
        ensure!(bytes.len() <= self.limit, "gRPC 消息超过最大长度");
        Ok(Bytes::from(bytes))
    }
}

struct Sender {
    endpoint: Endpoint,
    messages: mpsc::Sender<Bytes>,
}

impl Sender {
    fn write(&self, object: &Value) -> Result<Bytes> {
        let raw = self.endpoint.encode(object)?;
        self.messages.try_send(raw.clone()).map_err(|e| match e {
            mpsc::error::TrySendError::Closed(_) => anyhow!("流已关闭"),
            mpsc::error::TrySendError::Full(_) => anyhow!("发送队列已满，请稍后重试"),
        })?;
        Ok(raw)
    }
}

pub struct Wire {
    shared: Shared,
    listener: AsyncMutex<Option<server::Listener>>,
    clients: TaskTracker,
    shutdown: CancellationToken,
}

impl Wire {
    pub fn new(events: broadcast::Sender<Value>) -> Self {
        Self {
            shared: Arc::new(Mutex::new(State::new(events))),
            listener: AsyncMutex::default(),
            clients: TaskTracker::new(),
            shutdown: CancellationToken::new(),
        }
    }

    pub fn busy(&self) -> bool {
        let state = self.shared.lock().unwrap();
        state.running() || state.active_calls() > 0
    }

    pub fn listening(&self) -> bool {
        self.shared.lock().unwrap().running()
    }

    pub async fn call(
        &self,
        op: &str,
        input: Value,
        registry: Option<Arc<Registry>>,
    ) -> Result<Value> {
        ensure!(!self.shutdown.is_cancelled(), "gRPC 进程正在停止");
        let compiled = || registry.ok_or_else(|| anyhow!("请先编译 proto 文件"));
        match op {
            "startServer" => self.start_server(input, compiled()?).await,
            "stopServer" => {
                self.stop_server().await;
                Ok(Value::Null)
            }
            "getServerStatus" => Ok(self.shared.lock().unwrap().status()),
            "getMessageList" => Ok(self.shared.lock().unwrap().history(&input)),
            "getMessageDetail" => self.shared.lock().unwrap().detail(
                number(&input)
                    .or_else(|| number(&input["id"]))
                    .unwrap_or_default(),
            ),
            "clearMessageHistory" => {
                self.shared.lock().unwrap().clear();
                Ok(Value::Null)
            }
            "getStreamList" => Ok(self.shared.lock().unwrap().streams()),
            "sendStreamMessage" => self.shared.lock().unwrap().send_server(&input),
            "closeStream" => {
                self.shared
                    .lock()
                    .unwrap()
                    .close_stream(number(&input["streamId"]).unwrap_or_default())?;
                Ok(Value::Null)
            }
            "clientStartCall" => self.start_call(input, compiled()?),
            "clientSendMessage" => self.shared.lock().unwrap().send_client(&input),
            "clientEndCall" => self.shared.lock().unwrap().end_call(&input),
            "clientCancelCall" => self.shared.lock().unwrap().cancel_call(&input),
            "getClientCallList" => Ok(self.shared.lock().unwrap().calls()),
            _ => bail!("未知 gRPC 操作"),
        }
    }

    pub async fn shutdown(&self) {
        {
            // Synchronize with the last start_call before waiting for the
            // task tracker. A caller cannot register a late task after wait.
            let _state = self.shared.lock().unwrap();
            self.shutdown.cancel();
            self.clients.close();
        }
        self.stop_server().await;
        self.clients.wait().await;
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}
