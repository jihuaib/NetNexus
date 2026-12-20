//! NETCONF client for the YANG worker. The SSH channel, RPC correlation and
//! subscriptions belong to a transport generation, independently of the UI.
mod inventory;
mod rpc;
mod subscriptions;
#[cfg(test)]
mod tests;
mod transport;

use anyhow::{bail, ensure, Context, Result};
use chrono::{SecondsFormat, Utc};
use roxmltree::{Document, Node};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::{
    sync::{broadcast, mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};
use uuid::Uuid;

const BASE: &str = "urn:ietf:params:xml:ns:netconf:base:1.0";
const NOTIFICATION: &str = "urn:ietf:params:xml:ns:netconf:notification:1.0";
const SN: &str = "urn:ietf:params:xml:ns:yang:ietf-subscribed-notifications";
const PUSH: &str = "urn:ietf:params:xml:ns:yang:ietf-yang-push";
const DS: &str = "urn:ietf:params:xml:ns:yang:ietf-datastores";
const MAX_RPC_BYTES: usize = 8 * 1024 * 1024;
const INLINE_REPLY_BYTES: usize = 256 * 1024;
const RPC_TIMEOUT_MS: u64 = 300000;
const MAX_PENDING: usize = 32;
const MAX_RETIRED_IDS: usize = 4096;
const MAX_OPERATION_ID_CHARS: usize = 160;
const MAX_RECONNECT_SECONDS: u64 = 30;
const CLOSE_TIMEOUT_MS: u64 = 5000;

#[derive(Debug)]
struct NetconfError {
    code: &'static str,
    message: String,
    details: Value,
}
impl std::fmt::Display for NetconfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.message.fmt(f)
    }
}
impl std::error::Error for NetconfError {}
fn failure(code: &'static str, message: impl Into<String>, details: Value) -> anyhow::Error {
    NetconfError {
        code,
        message: message.into(),
        details,
    }
    .into()
}
pub fn error_data(error: &anyhow::Error) -> Value {
    match error.downcast_ref::<NetconfError>() {
        Some(e) => json!({"code":e.code,"details":e.details}),
        None => json!({"code":"NETCONF_WORKER_ERROR","details":{"message":error.to_string()}}),
    }
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}
fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default().trim()
}
fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}
fn duration(v: &Value, key: &str, default: u64) -> Duration {
    Duration::from_millis(
        v[key]
            .as_u64()
            .filter(|n| *n > 0)
            .unwrap_or(default)
            .min(u32::MAX.into()),
    )
}
fn escape(xml: &str) -> String {
    xml.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
fn children<'a, 'i: 'a>(node: Node<'a, 'i>, name: &'a str) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children().filter(move |n| n.has_tag_name(name))
}
fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| n.has_tag_name(name))
}
fn text<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<&'a str> {
    child(node, name)?
        .text()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

#[derive(Clone)]
pub struct Netconf(Arc<Shared>);
struct Shared {
    state: Mutex<State>,
    lifecycle: tokio::sync::Mutex<()>,
    artifacts: tokio::sync::Mutex<rpc::Artifacts>,
}
struct State {
    generation: u64,
    events: broadcast::Sender<Value>,
    info: Value,
    rpc_timeout: Duration,
    task: Option<JoinHandle<()>>,
    writer: Option<mpsc::Sender<String>>,
    next_id: u64,
    pending: HashMap<String, Pending>,
    retired: HashSet<String>,
    subscriptions: VecDeque<Value>,
}
struct Pending {
    request: rpc::Request,
    sender: oneshot::Sender<Result<Reply>>,
}
struct Reply {
    xml: String,
    envelope: Option<String>,
    request: rpc::Request,
    subscription: Option<Value>,
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}
impl State {
    fn emit(&self, event: &str, data: Value) {
        let _ = self.events.send(json!({"type":event,"data":data}));
    }

    fn snapshot(&self) -> Value {
        let active: Vec<_> = self
            .subscriptions
            .iter()
            .filter(|s| subscriptions::live(s))
            .collect();
        let mut info = self.info.clone();
        info["activeSubscriptionCount"] = json!(active.len());
        info["activeSubscription"] = json!(active.first());
        info["subscription"] = info["activeSubscription"].clone();
        info["subscriptionActive"] = json!(!active.is_empty());
        info["activeSubscriptions"] = json!(active);
        info
    }
    fn emit_state(&self) {
        self.emit("netconf:sessionEvent", self.snapshot());
    }
    fn status(&mut self, status: &str) {
        self.info["status"] = json!(status);
        self.info["state"] = json!(status);
        self.info["connected"] = json!(status == "connected");
        self.emit_state();
    }
    fn connected(&mut self, info: Value, writer: mpsc::Sender<String>) {
        self.info = info;
        inventory::apply_support(&mut self.info, &Value::Null);
        self.writer = Some(writer);
        self.next_id = 1;
        self.retired.clear();
        self.status("connected");
    }

    fn stop(&mut self, reason: &str) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(task) = self.task.take() {
            task.abort()
        }
        self.lost(reason);
        self.status("disconnected");
    }
    fn lost(&mut self, reason: &str) {
        self.writer = None;
        for (id, pending) in self.pending.drain() {
            let _ = pending.sender.send(Err(failure(
                "NETCONF_DISCONNECTED",
                "NETCONF 连接已关闭",
                json!({"messageId":id,"requestXml":pending.request.xml,"reason":reason}),
            )));
        }
        self.terminate_all(reason);
        self.info["connectedAt"] = Value::Null;
        self.info["disconnectedAt"] = json!(now());
        self.info["sessionId"] = Value::Null;
        self.info["baseVersion"] = Value::Null;
        self.info["capabilities"] = json!([]);
        self.info["serverCapabilities"] = json!([]);
        self.info["capabilityDiscoveryPending"] = json!(false);
        inventory::apply_support(&mut self.info, &Value::Null);
    }
    fn matches(&self, profile_id: &str) -> bool {
        profile_id.is_empty() || self.info["profileId"] == profile_id
    }
    fn receive(&mut self, xml: String, envelope: Option<String>) -> Result<()> {
        let doc =
            Document::parse(envelope.as_deref().unwrap_or(&xml)).context("NETCONF XML 无效")?;
        let root = doc.root_element();
        if root.has_tag_name("notification") {
            if root.tag_name().namespace() == Some(NOTIFICATION) {
                self.notification(root);
            }
            return Ok(());
        }
        ensure!(
            root.has_tag_name("rpc-reply")
                && matches!(root.tag_name().namespace(), None | Some(BASE)),
            "无效 NETCONF 消息类型"
        );
        let Some(id) = root.attribute("message-id") else {
            // An uncorrelated reply cannot complete an outstanding operation.
            return Ok(());
        };
        if self.retired.remove(id) {
            return Ok(());
        }
        let Some(pending) = self.pending.remove(id) else {
            return Ok(());
        };
        // Process lifecycle changes before reading another frame. A publisher
        // can send the first notification immediately after its RPC reply.
        let subscription = if child(root, "rpc-error").is_none() {
            match self.apply_subscription(&pending.request, root) {
                Ok(s) => s,
                Err(e) => {
                    let _ = pending.sender.send(Err(e));
                    bail!("无法跟踪订阅状态");
                }
            }
        } else {
            None
        };
        let _ = pending.sender.send(Ok(Reply {
            xml,
            envelope,
            request: pending.request,
            subscription,
        }));
        Ok(())
    }
    fn cancel(&mut self, id: &str, timed_out: bool) {
        let Some(pending) = self.pending.remove(id) else {
            return;
        };
        let req = pending.request;
        self.retired.insert(id.to_owned());
        let (code, msg) = if timed_out {
            ("NETCONF_RPC_TIMEOUT", "NETCONF RPC 超时")
        } else {
            ("NETCONF_RPC_CANCELLED", "NETCONF RPC 已取消")
        };
        let details = json!({"messageId":id,"requestXml":req.xml,"message":msg,"code":code});
        let _ = pending.sender.send(Err(failure(code, msg, details)));
        if req.establishing() || self.retired.len() >= MAX_RETIRED_IDS {
            self.stop("unconfirmed-session-state");
        } else if let Some(subscription) = req.subscription {
            self.uncertain(&subscription, &req.operation, code, msg);
        }
    }
}

// Dropping an HTTP request must release its pending RPC too. A late reply
// cannot be matched to another operation that reused the message-id.
struct Waiter<'a> {
    shared: &'a Shared,
    generation: u64,
    id: String,
    armed: bool,
}
impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut state = self.shared.state.lock().unwrap();
            if self.generation == state.generation {
                state.cancel(&self.id, false)
            }
        }
    }
}

impl Netconf {
    pub fn new(events: broadcast::Sender<Value>) -> Self {
        Self(Arc::new(Shared {
            lifecycle: Default::default(),
            artifacts: Default::default(),
            state: Mutex::new(State {
                generation: 0,
                events,
                info: disconnected(""),
                rpc_timeout: Duration::from_millis(RPC_TIMEOUT_MS),
                task: None,
                writer: None,
                next_id: 1,
                pending: HashMap::new(),
                retired: HashSet::new(),
                subscriptions: VecDeque::new(),
            }),
        }))
    }
    pub async fn active(&self) -> bool {
        let state = self.0.state.lock().unwrap();
        state.writer.is_some() || state.info["status"] == "reconnecting"
    }

    async fn connect(&self, mut p: Value, test: bool) -> Result<Value> {
        let _lock = self.0.lifecycle.lock().await;
        let started = Instant::now();
        if !test {
            ensure!(!string(&p, "id").is_empty(), "NETCONF 连接缺少 profile id");
            let s = self.0.state.lock().unwrap();
            if s.info["connected"] == true && s.info["profileId"] == p["id"] {
                return Ok(s.snapshot());
            }
        }
        let conn = transport::open(&p).await?;
        if test {
            let mut info = conn.info.clone();
            inventory::apply_support(&mut info, &Value::Null);
            info["status"] = json!("connected");
            info["connected"] = json!(true);
            conn.close_test().await;
            info["latency"] = json!(started.elapsed().as_millis());
            return Ok(info);
        }
        // Pin the first observed key for subsequent reconnects in this worker.
        p["hostKeyFingerprint"] = conn.info["hostKeyFingerprint"].clone();
        let (writer, requests) = mpsc::channel(MAX_PENDING);
        let mut state = self.0.state.lock().unwrap();
        if state.task.is_some() {
            state.stop("session-disconnected")
        }
        state.generation = state.generation.wrapping_add(1);
        state.rpc_timeout = duration(&p, "rpcTimeout", RPC_TIMEOUT_MS);
        let generation = state.generation;
        state.connected(conn.info.clone(), writer);
        let weak = Arc::downgrade(&self.0);
        state.task = Some(tokio::spawn(supervise(weak, generation, p, conn, requests)));
        Ok(state.snapshot())
    }

    async fn disconnect(&self, profile: &str, purge: bool) -> Result<Value> {
        let _lock = self.0.lifecycle.lock().await;
        let connected = {
            let mut state = self.0.state.lock().unwrap();
            if purge {
                state.subscriptions.retain(|s| s["profileId"] != profile)
            }
            if !state.matches(profile) {
                return Ok(disconnected(profile));
            }
            let connected = state.writer.is_some();
            if connected {
                state.status("disconnecting")
            }
            connected
        };
        if connected {
            let _ = self
                .exchange(
                    profile,
                    json!({"timeout":CLOSE_TIMEOUT_MS}),
                    Some("<close-session/>".into()),
                )
                .await;
        }
        let mut state = self.0.state.lock().unwrap();
        state.stop("session-disconnected");
        if purge {
            state.info = disconnected("");
            return Ok(disconnected(profile));
        }
        Ok(state.snapshot())
    }
    async fn exchange(
        &self,
        profile: &str,
        input: Value,
        internal: Option<String>,
    ) -> Result<Reply> {
        let (mut waiter, mut rx, wait) = {
            let mut state = self.0.state.lock().unwrap();
            if !state.matches(profile)
                || state.writer.is_none()
                || (state.info["connected"] != true
                    && internal.as_deref() != Some("<close-session/>"))
            {
                return Err(failure(
                    "NETCONF_NOT_CONNECTED",
                    "请先连接 NETCONF 设备",
                    Value::Null,
                ));
            }
            ensure!(state.pending.len() < MAX_PENDING, "等待设备响应的 RPC 过多");
            let wait = duration(&input, "timeout", state.rpc_timeout.as_millis() as u64);
            let req = rpc::prepare(&mut state, input, internal)?;
            let id = req.id.clone();
            if state.pending.contains_key(&id) {
                return Err(failure(
                    "NETCONF_DUPLICATE_MESSAGE_ID",
                    "RPC message-id 正在使用",
                    json!({"messageId":id}),
                ));
            }
            if state.retired.contains(&id) {
                return Err(failure(
                    "NETCONF_RETIRED_MESSAGE_ID",
                    "该 message-id 正在等待迟到的响应",
                    json!({"messageId":id}),
                ));
            }
            // Keep the owner in the correlation key, outside the caller's ID limit.
            let local_id = req
                .operation_id
                .split_once(':')
                .filter(|(owner, _)| Uuid::try_parse(owner).is_ok())
                .map_or(req.operation_id.as_str(), |(_, id)| id);
            if local_id.chars().count() > MAX_OPERATION_ID_CHARS {
                return Err(failure(
                    "NETCONF_OPERATION_ID_INVALID",
                    "NETCONF operationId 超过长度限制",
                    Value::Null,
                ));
            }
            if !req.operation_id.is_empty()
                && state
                    .pending
                    .values()
                    .any(|p| p.request.operation_id == req.operation_id)
            {
                return Err(failure(
                    "NETCONF_OPERATION_ID_DUPLICATE",
                    "该 RPC 已在执行",
                    Value::Null,
                ));
            }
            let (sender, rx) = oneshot::channel();
            state
                .writer
                .as_ref()
                .unwrap()
                .try_send(req.xml.clone())
                .map_err(|_| anyhow::anyhow!("NETCONF 发送队列已满或连接关闭"))?;
            state.pending.insert(
                id.clone(),
                Pending {
                    request: req,
                    sender,
                },
            );
            (
                Waiter {
                    shared: &self.0,
                    generation: state.generation,
                    id,
                    armed: true,
                },
                rx,
                wait,
            )
        };
        let response = match timeout(wait, &mut rx).await {
            Ok(v) => v,
            Err(_) => {
                {
                    let mut state = self.0.state.lock().unwrap();
                    if waiter.generation == state.generation {
                        state.cancel(&waiter.id, true)
                    }
                }
                rx.await
            }
        };
        waiter.armed = false;
        response.context("NETCONF 连接已关闭")?
    }
    pub async fn call(&self, operation: &str, mut input: Value) -> Result<Value> {
        let profile = string(&input, "profileId").to_owned();
        match operation {
            "testConnection" | "connect" => {
                self.connect(input, operation == "testConnection").await
            }
            "disconnect" | "disconnectAll" | "purgeProfile" => {
                self.disconnect(&profile, operation == "purgeProfile").await
            }
            "getSessionState" => {
                let state = self.0.state.lock().unwrap();
                Ok(if state.matches(&profile) {
                    state.snapshot()
                } else {
                    disconnected(&profile)
                })
            }
            "getSubscriptions" => {
                let mut state = self.0.state.lock().unwrap();
                state.expire_subscriptions();
                Ok(state.subscriptions(&profile))
            }
            "discoverModules" => self.discover(&profile).await,
            "getSchema" => {
                self.schema(&profile, input.get("module").unwrap_or(&input))
                    .await
            }
            "executeOperation" | "sendRpc" => {
                let raw = if operation == "sendRpc" {
                    Some(
                        input["rpc"]
                            .as_str()
                            .or(input["xml"].as_str())
                            .unwrap_or_default()
                            .trim()
                            .to_owned(),
                    )
                } else {
                    None
                };
                let extract = input["operation"] == "get-config" && input["extractConfig"] == true;
                let started = Instant::now();
                if let Some(map) = input.as_object_mut() {
                    map.remove("rpc");
                    map.remove("xml");
                }
                if (input["operation"] == "establish-subscription"
                    || raw
                        .as_deref()
                        .is_some_and(|xml| xml.contains("establish-subscription")))
                    && raw.as_deref().is_none_or(|xml| xml.len() <= MAX_RPC_BYTES)
                {
                    self.wait_for_discovery(&profile).await?;
                }
                let reply = self.exchange(&profile, input, raw).await?;
                let mut result = reply.result(extract, started.elapsed())?;
                if reply.xml.len() > INLINE_REPLY_BYTES {
                    self.0
                        .artifacts
                        .lock()
                        .await
                        .save(&reply.xml, &mut result)
                        .await;
                }
                Ok(result)
            }
            "cancelOperation" => {
                let mut state = self.0.state.lock().unwrap();
                let op_id = string(&input, "operationId");
                let Some(id) = state
                    .pending
                    .iter()
                    .find(|(_, p)| !op_id.is_empty() && p.request.operation_id == op_id)
                    .map(|(id, _)| id.clone())
                else {
                    return Err(failure(
                        "NETCONF_RPC_NOT_PENDING",
                        "NETCONF RPC 已结束或不存在",
                        Value::Null,
                    ));
                };
                if !state.matches(&profile) {
                    return Err(failure(
                        "NETCONF_RPC_CANCEL_PROFILE_MISMATCH",
                        "RPC 与目标 Profile 不匹配",
                        Value::Null,
                    ));
                }
                state.cancel(&id, false);
                Ok(
                    json!({"cancelled":true,"profileId":state.info["profileId"],"operationId":op_id}),
                )
            }
            "saveRpcReply" => {
                self.0
                    .artifacts
                    .lock()
                    .await
                    .load(string(&input, "token"))
                    .await
            }
            _ => bail!("不支持的 NETCONF 请求"),
        }
    }
}

fn disconnected(profile: &str) -> Value {
    let mut info = json!({"profileId":profile,"status":"disconnected","state":"disconnected","connected":false,
        "capabilities":[],"serverCapabilities":[],"subscription":null,"activeSubscription":null,
        "activeSubscriptions":[],"activeSubscriptionCount":0,"subscriptionActive":false});
    inventory::apply_support(&mut info, &Value::Null);
    info
}

async fn supervise(
    weak: Weak<Shared>,
    mut generation: u64,
    mut profile: Value,
    mut conn: transport::Connection,
    mut requests: mpsc::Receiver<String>,
) {
    let reconnect = profile["autoReconnect"] == true;
    if !reconnect {
        profile = Value::Null
    }
    loop {
        let error = conn.run(requests, &weak, generation).await.err();
        {
            let Some(shared) = weak.upgrade() else { return };
            let mut state = shared.state.lock().unwrap();
            if state.generation != generation {
                return;
            }
            let closing = state.info["status"] == "disconnecting";
            state.lost(if closing {
                "session-disconnected"
            } else {
                "connection-lost"
            });
            if !closing {
                state.info["lastError"] = json!({"message":error.map(|e|e.to_string()).unwrap_or_else(||"连接已关闭".into())});
            }
            if !reconnect || closing {
                state.status("disconnected");
                return;
            }
            state.generation = state.generation.wrapping_add(1);
            generation = state.generation;
            state.status("reconnecting");
        }
        let mut attempt = 0u32;
        loop {
            let delay = 2u64.saturating_pow(attempt).min(MAX_RECONNECT_SECONDS);
            tokio::time::sleep(Duration::from_secs(delay)).await;
            attempt = attempt.saturating_add(1);
            let result = transport::open(&profile).await;
            let Some(shared) = weak.upgrade() else { return };
            let mut state = shared.state.lock().unwrap();
            if state.generation != generation {
                return;
            }
            match result {
                Ok(next) => {
                    let (tx, rx) = mpsc::channel(MAX_PENDING);
                    state.connected(next.info.clone(), tx);
                    conn = next;
                    requests = rx;
                    break;
                }
                Err(e) => {
                    let data = error_data(&e);
                    state.info["lastError"] = json!({"code":data["code"],"details":data["details"],"message":e.to_string()});
                    state.info["reconnectAttempt"] = json!(attempt);
                    if data["code"] == "NETCONF_HOST_KEY_MISMATCH" {
                        state.status("disconnected");
                        return;
                    }
                    state.emit_state();
                }
            }
        }
    }
}
