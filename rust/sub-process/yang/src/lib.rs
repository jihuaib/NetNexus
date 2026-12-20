pub use netnexus_yang_native::notices;
pub mod models;
pub mod netconf;

use models::Models;
use netconf::Netconf;
use serde_json::{json, Value};
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use tokio::sync::{broadcast, Mutex};
use uuid::Uuid;

const EVENT_CAPACITY: usize = 256;
const MAX_REMOTE_SCHEMA_BYTES: usize = 8 * 1024 * 1024;

pub struct Yang {
    models: Arc<Models>,
    client: Netconf,
    discovery: Mutex<()>,
    inventories: Mutex<HashMap<String, Value>>,
    events: broadcast::Sender<Value>,
}

impl Yang {
    pub fn new(directory: PathBuf) -> Self {
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        Self {
            models: Arc::new(Models::new(directory)),
            client: Netconf::new(events.clone()),
            discovery: Mutex::default(),
            inventories: Mutex::default(),
            events,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    // Refresh on each new hello, including automatic reconnects. Repeated
    // capability and subscription events for that same session are snapshots.
    pub async fn refresh_sessions(self: &Arc<Self>) {
        let mut events = self.subscribe();
        let mut previous = None;
        loop {
            let data = match events.recv().await {
                Ok(event) if event["type"] == "netconf:sessionEvent" => event["data"].clone(),
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(_)) => self
                    .client
                    .call("getSessionState", json!({}))
                    .await
                    .unwrap_or_default(),
                Err(broadcast::error::RecvError::Closed) => break,
            };
            if data["status"] != "connected" {
                previous = None;
                continue;
            }
            let Some(id) = data["profileId"].as_str() else {
                continue;
            };
            let key = (
                id.to_owned(),
                data["sessionId"].clone(),
                data["connectedAt"].clone(),
            );
            if previous.as_ref() == Some(&key) {
                continue;
            }
            previous = Some(key);
            self.inventories.lock().await.remove(id);
            let _ = self.discover(id).await;
        }
    }

    async fn discover(&self, id: &str) -> anyhow::Result<Value> {
        let _discovery = self.discovery.lock().await;
        let before = self
            .client
            .call("getSessionState", json!({"profileId":id}))
            .await?;
        let inventory = self
            .client
            .call("discoverModules", json!({"profileId":id}))
            .await?;
        let current = self
            .client
            .call("getSessionState", json!({"profileId":id}))
            .await?;
        anyhow::ensure!(
            current["connected"] == true
                && before["sessionId"] == current["sessionId"]
                && before["connectedAt"] == current["connectedAt"],
            "NETCONF 会话已切换"
        );
        self.models
            .operation(
                "updateDeviceModels",
                json!({"profileId":id,"inventory":inventory}),
                |_| {},
            )
            .await
            .map_err(anyhow::Error::msg)?;
        self.inventories
            .lock()
            .await
            .insert(id.into(), inventory.clone());
        Ok(inventory)
    }

    async fn run(
        &self,
        op: &str,
        input: Value,
        progress: impl Fn(Value) + Send + Sync + 'static,
    ) -> anyhow::Result<Value> {
        let id = input["profileId"].as_str().unwrap_or_default().to_owned();
        match op {
            "discoverModules" => self.discover(&id).await,
            "downloadModules" => {
                let inventory = self.inventories.lock().await.get(&id).cloned();
                let inventory = match inventory {
                    Some(v) => v,
                    None => self.discover(&id).await?,
                };
                self.models
                    .download(
                        input,
                        inventory,
                        |module| {
                            let mut request: Value = module.clone();
                            request["module"] = module;
                            request["profileId"] = json!(id);
                            async move {
                                let mut response = self
                                    .client
                                    .call("getSchema", request)
                                    .await
                                    .map_err(|e| e.to_string())?;
                                match response["content"].take() {
                                    Value::String(text)
                                        if !text.trim().is_empty()
                                            && text.len() <= MAX_REMOTE_SCHEMA_BYTES =>
                                    {
                                        Ok(text)
                                    }
                                    _ => Err("设备返回的 YANG 模型为空或超过大小限制".into()),
                                }
                            }
                        },
                        progress,
                    )
                    .await
                    .map_err(anyhow::Error::msg)
            }
            "deleteProfile" => {
                self.client.call("purgeProfile", input.clone()).await?;
                let _discovery = self.discovery.lock().await;
                self.inventories.lock().await.remove(&id);
                self.models
                    .operation("deleteProfileWorkspace", input, progress)
                    .await
                    .map_err(anyhow::Error::msg)
            }
            "testConnection" | "connect" | "disconnect" | "getSessionState"
            | "getSubscriptions" | "executeOperation" | "sendRpc" | "cancelOperation"
            | "saveRpcReply" => {
                if matches!(op, "executeOperation" | "sendRpc")
                    && input["editorCompileId"].is_string()
                {
                    let ws = self
                        .models
                        .operation("getWorkspace", json!({"profileId":id}), |_| {})
                        .await
                        .map_err(anyhow::Error::msg)?;
                    anyhow::ensure!(
                        ws["schemaAvailable"] == true
                            && ws["compileId"] == input["editorCompileId"],
                        "Schema 已失效，请在主窗口重新打开节点"
                    );
                }
                if matches!(op, "connect" | "disconnect") {
                    self.inventories.lock().await.remove(&id);
                }
                self.client.call(op, input).await
            }
            _ => self
                .models
                .operation(op, input, progress)
                .await
                .map_err(anyhow::Error::msg),
        }
    }

    pub async fn perform(&self, op: &'static str, input: Value) -> Value {
        let profile = input["profileId"].clone();
        let tx = self.events.clone();
        let action = match op {
            "importFiles" | "importDirectory" => "import",
            "compile" => "compile",
            "downloadModules" => "download",
            _ => "",
        };
        let task = Uuid::new_v4().to_string();
        let progress = move |mut data: Value| {
            if action.is_empty() || !data.is_object() {
                return;
            }
            data["profileId"] = profile.clone();
            data["action"] = json!(action);
            data["taskId"] = json!(task);
            let _ = tx.send(json!({"type":"yang:taskProgress","data":data}));
        };
        let result = self.run(op, input, progress.clone()).await;
        let mut response = match result {
            Ok(data) => {
                if !action.is_empty() {
                    let success = data["success"] != false;
                    let mut summary = json!({"success":success, "compileId":data["compileId"],"partialSchema":data["partialSchema"]});
                    if let Some(failed) = data["failed"].as_array() {
                        summary["failed"] = json!(failed);
                    }
                    progress(
                        json!({"phase":if success {"completed"} else {"failed"},"percent":100,"result":summary,
                        "message":data["diagnostics"].get(0).and_then(|d|d["message"].as_str()).unwrap_or_default()}),
                    );
                }
                json!({"status":"success","data":data})
            }
            Err(error) => {
                progress(json!({"phase":"failed","percent":100,"message":error.to_string()}));
                json!({"status":"error","msg":error.to_string(),"data":netconf::error_data(&error)})
            }
        };
        response["active"] = json!(self.client.active().await);
        response
    }
}
