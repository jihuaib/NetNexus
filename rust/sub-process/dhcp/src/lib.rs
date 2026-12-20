//! DHCPv4 and DHCPv6 share a child process, with separate sockets and leases.
mod config;
mod interfaces;
mod lease;
mod network;
mod server;
mod v4;
mod v6;

use config::Config;
use netnexus_contracts::process::EVENT_CAPACITY;
use network::Runtime;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::{broadcast, Mutex};

pub const SERVER_STATUS: u8 = 3;

pub fn validate(config: &Value) -> Result<(), String> {
    Config::parse(config.clone()).map(drop)
}

pub struct Dhcp {
    active: Arc<Mutex<Option<Runtime>>>,
    events: broadcast::Sender<Value>,
    loopback: bool,
}

fn snapshot(runtime: Option<&Runtime>) -> Value {
    json!({
        "running":runtime.is_some(),
        "status":if runtime.is_some() { "running" } else { "stopped" },
        "serverIp":runtime.map(|r| r.server_ip),
        "serverPort":runtime.map(|r| r.server_port),
        "v6Running":runtime.is_some_and(|r| r.v6.is_some()),
        "v6ServerPort":runtime.and_then(|r| r.v6_port),
        "v6Error":runtime.and_then(|r| r.v6_error.as_ref())
    })
}

impl Dhcp {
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

    pub async fn start(&self, config: Value) -> Result<(), String> {
        let mut active = self.active.lock().await;
        if active.is_some() {
            return Err("DHCP 服务器已经启动".into());
        }
        *active = Some(Runtime::start(
            Config::parse(config)?,
            self.loopback,
            &self.events,
        )?);
        let _ = self
            .events
            .send(json!({"type":SERVER_STATUS, "data":snapshot(active.as_ref())}));
        Ok(())
    }

    pub async fn stop(&self) -> Result<(), String> {
        let mut active = self.active.clone().lock_owned().await;
        let Some(runtime) = active.take() else {
            return Err("DHCP 服务器未启动".into());
        };
        let events = self.events.clone();
        // Keep starts serialized with socket teardown even if a caller
        // disconnects while this transition is in progress.
        tokio::spawn(async move {
            runtime.stop().await;
            let _ = events.send(json!({"type":SERVER_STATUS, "data":snapshot(None)}));
            drop(active);
        })
        .await
        .map_err(|err| format!("DHCP 服务器停止失败，{err}"))
    }

    pub async fn snapshot(&self) -> Value {
        snapshot(self.active.lock().await.as_ref())
    }

    pub async fn leases(&self) -> Value {
        let mut leases = Vec::new();
        if let Some(active) = self.active.lock().await.as_ref() {
            active.v4.lock().await.list(&mut leases);
            if let Some(v6) = &active.v6 {
                v6.lock().await.list(&mut leases);
            }
        }
        Value::Array(leases)
    }

    pub async fn release(&self, v6: bool, id: String) -> Result<(), String> {
        let state = self.active.lock().await;
        let active = state.as_ref().ok_or("DHCP 服务器未启动")?;
        let released = if v6 {
            let leases = active.v6.as_ref().ok_or("DHCPv6 服务器未启动")?;
            leases.lock().await.release(&id)
        } else {
            active.v4.lock().await.release(&id)
        };
        if released {
            Ok(())
        } else {
            Err("未找到该客户端的租约".into())
        }
    }
}
