//! Host-side state for the independent gRPC process. Opening a workspace
//! or a monitor must never implicitly bind a port or start a worker.
mod settings;
use super::{events::Events, ProtocolHost};
use anyhow::{anyhow, bail, Context, Result};
use netnexus_contracts::{
    grpc::{Resource, EVENT, EVENT_SERVER, RUNTIME},
    Error,
};
use netnexus_grpc::workspace::Workspace;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::{watch, RwLock};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_PAGE_SIZE: u64 = 20;

pub struct Grpc {
    host: Option<Arc<dyn ProtocolHost>>,
    events: Arc<Events>,
    directory: PathBuf,
    settings: Arc<settings::Settings>,
    lifecycle: RwLock<()>,
    starting: AtomicBool,
    serving: AtomicBool,
    stopped: watch::Sender<()>,
}

fn success(data: Value) -> Value {
    json!({"status":"success","data":data})
}

impl Grpc {
    pub(super) fn new(
        directory: &Path,
        host: Option<Arc<dyn ProtocolHost>>,
        events: Arc<Events>,
    ) -> Self {
        Self {
            host,
            events,
            directory: directory.to_owned(),
            settings: Arc::new(settings::Settings::new(directory)),
            lifecycle: Default::default(),
            starting: Default::default(),
            serving: Default::default(),
            stopped: watch::channel(()).0,
        }
    }

    fn running(&self) -> bool {
        self.host.as_ref().is_some_and(|h| h.grpc_running())
    }

    fn snapshot(&self) -> Value {
        let starting = self.starting.load(Ordering::Acquire);
        let running = !starting && self.running();
        json!({"running":running,"starting":starting,"serverRunning":running && self.serving.load(Ordering::Acquire)})
    }

    fn server_state(&self, serving: bool) {
        if self.serving.swap(serving, Ordering::AcqRel) != serving {
            if !serving {
                self.stopped.send_replace(());
            }
            self.events.grpc(RUNTIME, self.snapshot());
        }
    }

    pub fn lost(&self) {
        // A crashed worker cannot send its final listener event. Normal
        // shutdown already cleared this flag when relaying the worker event.
        if self.serving.swap(false, Ordering::AcqRel) {
            self.events.grpc(
                EVENT,
                json!({"type": EVENT_SERVER, "data": {"status": "stopped"}}),
            );
        }
        self.stopped.send_replace(());
        self.events.grpc(RUNTIME, self.snapshot());
    }

    pub async fn wait_for_stop(&self) {
        let mut stopped = self.stopped.subscribe();
        if self.running() {
            let _ = stopped.changed().await;
        }
    }

    pub fn relay(&self, event: Value) {
        if event["type"] == EVENT_SERVER {
            self.server_state(event["data"]["status"] == "running");
        }
        self.events.grpc(EVENT, event);
    }

    async fn transition(&self, host: &dyn ProtocolHost, res: Resource) -> Result<Value> {
        let _guard = self.lifecycle.write().await;
        if res.op == "startRuntime" {
            if !self.running() {
                self.starting.store(true, Ordering::Release);
                self.events.grpc(RUNTIME, self.snapshot());
                let result = host.grpc_request(res, json!({})).await;
                if !matches!(&result,Ok(reply) if reply["status"]=="success") {
                    host.close_grpc().await;
                }
                self.starting.store(false, Ordering::Release);
                self.events.grpc(RUNTIME, self.snapshot());
                let reply = result.map_err(|message| anyhow!(message))?;
                if reply["status"] != "success" {
                    return Ok(reply);
                }
            }
        } else {
            if !self.running() {
                bail!("gRPC 协议进程未启动")
            }
            let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, host.grpc_request(res, json!({}))).await;
            host.close_grpc().await;
            self.lost();
        }
        Ok(success(self.snapshot()))
    }

    async fn stopped(&self, op: &'static str, input: Value) -> Result<Value> {
        let data = match op {
            "getProtoConfig" | "clearProtos" => {
                let dir = self.directory.clone();
                tokio::task::spawn_blocking(move || Workspace::stopped(&dir, op, input)).await??
            }
            "getServerStatus" => json!({"running":false,"workerAlive":false,"status":null}),
            "getStreamList" | "getClientCallList" => json!({"list":[],"total":0}),
            "getMessageList" => {
                json!({"list":[],"total":0,"page":input["page"].as_u64().unwrap_or(1),
                "pageSize":input["pageSize"].as_u64().unwrap_or(DEFAULT_PAGE_SIZE)})
            }
            "clearMessageHistory" => Value::Null,
            _ => bail!("gRPC 协议进程未启动"),
        };
        Ok(success(data))
    }

    pub async fn request(&self, res: Resource, mut input: Value) -> Result<Value> {
        let op = res.op;
        if op == "getRuntimeState" {
            return Ok(success(self.snapshot()));
        }
        if matches!(
            op,
            "getClientConfig"
                | "getServerConfig"
                | "saveClientConfig"
                | "saveServerConfig"
                | "startServer"
                | "clientStartCall"
        ) {
            let settings = self.settings.clone();
            input = tokio::task::spawn_blocking(move || settings.resolve(op, input)).await??;
            if !matches!(op, "startServer" | "clientStartCall") {
                return Ok(success(input));
            }
        }
        match op {
            "startRuntime" | "stopRuntime" => {
                let host = self.host.as_deref().context("当前服务未配置 gRPC 子进程")?;
                self.transition(host, res).await
            }
            // Serialize listener changes and compare-and-save even when the
            // workspace is offline and has no worker mutex protecting it.
            "clearProtos" | "startServer" | "stopServer" => {
                let _guard = self.lifecycle.write().await;
                self.forward(res, input).await
            }
            _ => {
                let _guard = self.lifecycle.read().await;
                self.forward(res, input).await
            }
        }
    }

    async fn forward(&self, res: Resource, input: Value) -> Result<Value> {
        let op = res.op;
        if !self.running() {
            return self.stopped(op, input).await;
        }
        let reply = self
            .host
            .as_deref()
            .context("当前服务未配置 gRPC 子进程")?
            .grpc_request(res, input)
            .await
            .map_err(|msg| anyhow!(msg))?;
        if reply["code"] == "staleRevision" {
            return Err(Error::StaleRevision.into());
        }
        if reply["status"] == "success" {
            match op {
                "startServer" => self.server_state(true),
                "stopServer" => self.server_state(false),
                "getServerStatus" => self.server_state(reply["data"]["running"] == true),
                _ => {}
            }
        }
        Ok(reply)
    }
}
