//! Host-side NETCONF lifecycle, user profiles and history. Read-only requests do
//! not start a process. Connection changes never serialize unrelated RPC waits.
mod history;
mod profiles;

use super::{events::Events, ProtocolHost};
use anyhow::{anyhow, bail, ensure, Result};
use history::History;
use netnexus_contracts::yang::{Resource, RESOURCES};
use netnexus_yang::models::Models;
use profiles::Profiles;
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    io::Write,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Mutex as AsyncMutex;

const REPLY_COUNT: usize = 32;
const TOTAL_REPLY_BYTES: usize = 256 * 1024 * 1024;
const WORKER_LIMIT: Duration = Duration::from_secs(30 * 60);
struct Reply {
    profile: String,
    token: String,
    xml: tempfile::NamedTempFile,
    bytes: usize,
}

pub struct Yang {
    host: Option<Arc<dyn ProtocolHost>>,
    directory: std::path::PathBuf,
    events: Arc<Events>,
    profiles: Mutex<Profiles>,
    lifecycle: AsyncMutex<()>,
    history: Mutex<History>,
    replies: Mutex<VecDeque<Reply>>,
    active: Mutex<String>,
}

fn success(data: Value) -> Value {
    json!({"status":"success","data":data})
}

fn stopped_compiler() -> Value {
    json!({
        "available":false,"required":true,"checking":false,"engine":"libyang",
        "source":"stopped","error":"YANG进程未启动","message":"YANG进程未启动，请先连接NETCONF设备",
        "installHint":"连接成功后将在YANG进程内检测libyang运行时"
    })
}

fn stopped_workspace(profile_id: &str) -> Value {
    json!({
        "profileId":profile_id,"workspaceId":"","name":"","createdAt":null,"updatedAt":null,
        "contentHash":null,"compileId":"","compiledAt":null,"success":null,
        "schemaAvailable":false,"partialSchema":false,"schemaModuleHashes":[],
        "excludedModuleHashes":[],"compiler":stopped_compiler(),"modules":[],
        "fileResults":[],"diagnostics":[],"diagnosticsTruncated":false,
        "summary":{"moduleCount":0,"nodeCount":0,"cacheHit":false,"errors":0,
            "warnings":0,"compiledFiles":0,"failedFiles":0},
        "schemaTree":null,"processRunning":false
    })
}

fn resource(name: &str) -> Resource {
    *RESOURCES
        .iter()
        .find(|res| res.operation == name)
        .expect("registered YANG resource")
}

impl Yang {
    pub(super) fn new(
        directory: &Path,
        host: Option<Arc<dyn ProtocolHost>>,
        events: Arc<Events>,
    ) -> Self {
        Self {
            host,
            directory: directory.into(),
            events,
            profiles: Mutex::new(Profiles::new(directory)),
            lifecycle: Default::default(),
            history: Default::default(),
            replies: Default::default(),
            active: Default::default(),
        }
    }

    fn running(&self) -> bool {
        self.host.as_ref().is_some_and(|host| host.yang_running())
    }

    fn snapshot(&self) -> Value {
        let running = self.running();
        json!({"running":running,"processRunning":running,"ready":running,"workspaceAvailable":running,"activeProfileId":*self.active.lock().unwrap()})
    }

    pub fn lost(&self) {
        self.active.lock().unwrap().clear();
        self.history.lock().unwrap().ended(None);
        self.events.yang("yang:runtimeChanged", self.snapshot());
    }

    pub fn relay(&self, name: &str, mut data: Value) {
        match name {
            "netconf:notification" => {
                let mut history = self.history.lock().unwrap();
                history.push(&mut data);
                self.events
                    .yang("netconf:notificationSummary", history.summary());
            }
            "netconf:subscriptionEvent" => self.history.lock().unwrap().subscription(&data),
            "netconf:sessionEvent" => {
                if data["status"] == "connected" {
                    if let Some(id) = data["profileId"].as_str() {
                        *self.active.lock().unwrap() = id.to_owned();
                    }
                }
            }
            "yang:taskProgress" => {}
            _ => return,
        }
        self.events.yang(name, data);
    }

    pub async fn reap(&self) {
        let _guard = self.lifecycle.lock().await;
        if let Some(host) = &self.host {
            if host.yang_running() {
                let status = host
                    .yang_request(resource("getSessionState"), json!({}))
                    .await;
                if status.is_ok_and(|v| v["active"] == false) {
                    host.close_yang().await;
                    self.lost();
                }
            }
        }
    }

    fn cache_reply(&self, id: &str, token: &str, content: &str) -> Result<()> {
        let mut xml = tempfile::NamedTempFile::new()?;
        xml.write_all(content.as_bytes())?;
        let mut replies = self.replies.lock().unwrap();
        replies.push_back(Reply {
            profile: id.into(),
            token: token.into(),
            xml,
            bytes: content.len(),
        });
        while replies.len() > REPLY_COUNT
            || replies.iter().map(|s| s.bytes).sum::<usize>() > TOTAL_REPLY_BYTES
        {
            replies.pop_front();
        }
        Ok(())
    }

    pub async fn request(
        &self,
        res: Resource,
        mut input: Value,
        scope: Option<&str>,
    ) -> Result<Value> {
        let op = res.operation;
        ensure!(input.is_object(), "请求格式无效");
        // Session changes share a queue with profile deletion. In-flight RPCs
        // and workspace operations must not block disconnect or cancellation.
        let changing = matches!(
            op,
            "saveProfile" | "deleteProfile" | "connect" | "testConnection" | "disconnect"
        );
        let _guard = if changing {
            Some(self.lifecycle.lock().await)
        } else {
            None
        };
        let mut active = self.active.lock().unwrap().clone();
        if scope.is_some_and(|id| id != active) {
            active.clear();
        }
        let id = input["profileId"]
            .as_str()
            .or(input["id"].as_str())
            .unwrap_or(&active)
            .to_owned();
        if let Some(scope) = scope {
            ensure!(
                matches!(op, "listProfiles" | "getRuntimeState" | "saveRpcReply") || scope == id,
                "窗口无权访问其他 Profile"
            );
        }
        match op {
            "listProfiles" => {
                return self
                    .profiles
                    .lock()
                    .unwrap()
                    .list(&active, scope)
                    .map(success)
            }
            "saveProfile" => {
                return self
                    .profiles
                    .lock()
                    .unwrap()
                    .prepare(&input, true)
                    .map(success)
            }
            "getRuntimeState" => {
                let mut runtime = self.snapshot();
                runtime["activeProfileId"] = json!(active);
                return Ok(success(runtime));
            }
            "getNotificationSummary"
            | "getNotificationHistory"
            | "markNotificationRead"
            | "clearNotificationHistory"
            | "deleteNotificationHistory"
            | "requestNotificationAction"
            | "getSubscriptions" => {
                let result = self.history.lock().unwrap().query(op, &input)?;
                if op == "requestNotificationAction" {
                    self.events.yang("netconf:notificationAction", result);
                    return Ok(success(json!({"accepted":true})));
                }
                if !op.starts_with("get") {
                    self.events
                        .yang("netconf:notificationSummary", result["summary"].clone());
                }
                return Ok(success(result));
            }
            "testConnection" | "connect" => {
                if input["id"].is_null() && input["profileId"].is_null() && input["host"].is_null()
                {
                    input["profileId"] = json!(active);
                }
                input = self.profiles.lock().unwrap().prepare(&input, false)?;
            }
            "deleteProfile" => self
                .profiles
                .lock()
                .unwrap()
                .check_revision(&id, input["revision"].as_u64())?,
            "saveRpcReply" => {
                let replies = self.replies.lock().unwrap();
                let reply = replies
                    .iter()
                    .find(|r| input["token"] == r.token && scope.is_none_or(|s| s == r.profile))
                    .ok_or_else(|| anyhow!("完整 RPC 响应已过期或不存在"))?;
                return Ok(success(
                    json!({"content":std::fs::read_to_string(reply.xml.path())?}),
                ));
            }
            _ => {}
        }
        if input["profileId"].is_null() {
            input["profileId"] = json!(id);
        }
        let id = input["profileId"].as_str().unwrap_or("").to_owned();
        let host = self.host.as_ref();
        let launch = res.starts_worker();
        // The active worker may be restoring this profile while holding the
        // model lock. End the session before deleting its workspace, just as
        // for an explicit disconnect. Never stop a different profile's worker.
        if op == "deleteProfile" && !id.is_empty() && id == active && self.running() {
            let host = host.ok_or_else(|| anyhow!("当前运行环境不支持协议子进程"))?;
            let closed = tokio::time::timeout(
                WORKER_LIMIT,
                host.yang_request(resource("disconnect"), json!({"profileId":id})),
            )
            .await
            .map_err(|_| anyhow!("YANG 操作超时"))?
            .map_err(anyhow::Error::msg)?;
            ensure!(
                closed["status"] == "success" && closed["active"] == false,
                "NETCONF 会话未关闭，无法删除工作区"
            );
            host.close_yang().await;
            self.lost();
        }
        let mut response = if !launch && !self.running() {
            // Stopped queries must never load the persisted workspace. The
            // worker restores it after a successful NETCONF connection.
            match op {
                "getSessionState" | "disconnect" => {
                    return Ok(success(json!({
                        "connected":false,"processRunning":false,"status":"disconnected",
                        "profileId":id,"capabilities":[],"activeSubscriptions":[]
                    })))
                }
                "getCompilerStatus" => return Ok(success(stopped_compiler())),
                "getWorkspace" => return Ok(success(stopped_workspace(&id))),
                "listModules" => return Ok(success(json!([]))),
                "deleteProfile" => {
                    // Explicit deletion must still clean up this profile's files.
                    success(
                        Arc::new(Models::new(self.directory.clone()))
                            .operation("deleteProfileWorkspace", input, |_| {})
                            .await
                            .map_err(anyhow::Error::msg)?,
                    )
                }
                _ => bail!("YANG 进程未启动，请先连接 NETCONF 设备"),
            }
        } else {
            let host = host.ok_or_else(|| anyhow!("当前运行环境不支持协议子进程"))?;
            let result = tokio::time::timeout(WORKER_LIMIT, host.yang_request(res, input)).await;
            match result {
                Ok(Ok(reply)) => reply,
                result => {
                    if launch && active.is_empty() {
                        host.close_yang().await;
                        self.lost();
                    }
                    bail!(
                        "{}",
                        result.err().map_or_else(
                            || "YANG 子进程请求失败".to_owned(),
                            |_| "YANG 操作超时".to_owned()
                        )
                    )
                }
            }
        };
        let live = response["active"] == true;
        response.as_object_mut().unwrap().remove("active");
        if response["status"] == "success" {
            match op {
                "connect" => {
                    *self.active.lock().unwrap() = id.clone();
                    self.events.yang("yang:runtimeChanged", self.snapshot());
                    if let Some(key) = response["data"]["hostKeyFingerprint"]
                        .as_str()
                        .filter(|k| !k.is_empty())
                    {
                        self.profiles.lock().unwrap().pin(&id, key)?;
                    }
                }
                "deleteProfile" => {
                    self.profiles.lock().unwrap().delete(&id)?;
                    self.history.lock().unwrap().purge(&id);
                    self.replies.lock().unwrap().retain(|r| r.profile != id);
                    self.events.yang(
                        "netconf:notificationSummary",
                        self.history.lock().unwrap().summary(),
                    );
                }
                "sendRpc" | "executeOperation" => {
                    if let Some(token) = response["data"]["replyFileToken"].as_str() {
                        let reply = host
                            .ok_or_else(|| anyhow!("YANG 子进程未启动"))?
                            .yang_request(resource("saveRpcReply"), json!({"token":token}))
                            .await
                            .map_err(anyhow::Error::msg)?;
                        let content = reply["data"]["content"]
                            .as_str()
                            .ok_or_else(|| anyhow!("完整 RPC 响应不可用"))?;
                        self.cache_reply(&id, token, content)?;
                    }
                }
                _ => {}
            }
        }
        if let Some(host) = host {
            if !live
                && (launch || matches!(op, "disconnect" | "deleteProfile"))
                && host.yang_running()
            {
                host.close_yang().await;
                self.lost();
            }
        }
        Ok(response)
    }
}
