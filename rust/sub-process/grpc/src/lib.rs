//! Dynamic gRPC workbench. Tonic owns transport and call semantics, while
//! immutable descriptor pools supply the service and message definitions.
pub mod registry;
pub mod wire;
pub mod workspace;

use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::{broadcast, Mutex};
use wire::Wire;
use workspace::Workspace;

const EVENT_CAPACITY: usize = 256;

pub struct Grpc {
    wire: Wire,
    workspace: Arc<Mutex<Workspace>>,
    loopback: bool,
    events: broadcast::Sender<Value>,
}

impl Grpc {
    pub async fn open(directory: PathBuf, loopback: bool) -> Result<Self> {
        let workspace = tokio::task::spawn_blocking(move || Workspace::open(&directory)).await??;
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        Ok(Self {
            wire: Wire::new(events.clone()),
            workspace: Arc::new(Mutex::new(workspace)),
            loopback,
            events,
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    pub async fn shutdown(&self) {
        self.wire.shutdown().await
    }

    async fn run(&self, op: &'static str, mut input: Value) -> Result<Value> {
        match op {
            "stopRuntime" => {
                self.shutdown().await;
                Ok(Value::Null)
            }
            "getMessageList"
            | "getMessageDetail"
            | "clearMessageHistory"
            | "getStreamList"
            | "closeStream"
            | "clientSendMessage"
            | "sendStreamMessage"
            | "clientEndCall"
            | "clientCancelCall"
            | "getClientCallList"
            | "getServerStatus"
            | "stopServer" => self.wire.call(op, input, None).await,
            "startServer" | "clientStartCall" => {
                if self.loopback && op == "startServer" {
                    input["host"] = json!(if input["host"]
                        .as_str()
                        .is_some_and(|ip| ip.contains(':'))
                    {
                        "::1"
                    } else {
                        "127.0.0.1"
                    });
                }
                let state = self.workspace.lock().await;
                self.wire.call(op, input, state.registry.clone()).await
            }
            _ => {
                let mut state = self.workspace.clone().lock_owned().await;
                if matches!(op, "compileProtos" | "clearProtos" | "importProtoProject") {
                    ensure!(
                        !self.wire.listening(),
                        "请先停止 gRPC 服务器，再更换 proto 定义"
                    );
                }
                tokio::task::spawn_blocking(move || state.call(op, input)).await?
            }
        }
    }

    pub async fn execute(&self, op: &'static str, input: Value) -> Value {
        match self.run(op, input).await {
            Ok(data) => json!({"status":"success","data":data}),
            Err(error) => {
                if matches!(
                    error.downcast_ref::<netnexus_contracts::Error>(),
                    Some(netnexus_contracts::Error::StaleRevision)
                ) {
                    return json!({"status":"error","code":"staleRevision","msg":error.to_string()});
                }
                let detail = error
                    .downcast_ref::<registry::CompileError>()
                    .map(|e| json!({"file":e.file,"line":e.line}));
                json!({"status":"error","msg":error.to_string(),"data":detail})
            }
        }
    }
}
