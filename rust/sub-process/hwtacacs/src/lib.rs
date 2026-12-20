//! HWTACACS+ authentication, authorization and accounting for one service instance.
mod auth;
mod config;
mod history;
mod network;
pub mod wire;

use network::Runtime;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::{broadcast, Mutex};

const EVENT_CAPACITY: usize = 256;
const REQUEST_RECEIVED: u8 = 1;
pub const SERVER_STATUS: u8 = 2;
const HISTORY_CLEARED: u8 = 3;
const SESSION_UPDATED: u8 = 4;

/// Validate the host's resolved launch request without binding any listeners.
pub fn validate(config: &Value) -> Result<(), String> {
    config::parse(config, false).map(|_| ())
}

pub struct Hwtacacs {
    active: Arc<Mutex<Option<Runtime>>>,
    events: broadcast::Sender<Value>,
    loopback: bool,
}

fn stopped() -> Value {
    json!({
        "running": false,
        "status": "stopped",
        "port": null,
        "port6": null,
        "requestCount": 0,
        "sessionCount": 0,
        "connectionCount": 0,
        "lastClient": "-",
        "lastRequestAt": null,
    })
}

impl Hwtacacs {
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
            return Err("HWTACACS+ 服务器已经启动".into());
        }
        let (settings, access) = config::parse(&config, self.loopback)?;
        *active = Some(Runtime::start(settings, access, &self.events)?);
        Ok(())
    }

    pub async fn stop(&self) -> Result<(), String> {
        let mut active = self.active.clone().lock_owned().await;
        let Some(runtime) = active.take() else {
            return Err("HWTACACS+ 服务器未启动".into());
        };
        // Retain the lifecycle lock until every TCP stream is closed, even if
        // the HTTP caller cancels its request before shutdown completes.
        let events = self.events.clone();
        tokio::spawn(async move {
            runtime.stop().await;
            let _ = events.send(json!({"type": SERVER_STATUS, "data": stopped()}));
            drop(active);
        })
        .await
        .map_err(|_| "停止 HWTACACS+ 服务器失败".to_owned())
    }

    pub async fn snapshot(&self) -> Value {
        self.active
            .lock()
            .await
            .as_ref()
            .map_or_else(stopped, Runtime::snapshot)
    }

    pub async fn requests(&self) -> Value {
        self.active
            .lock()
            .await
            .as_ref()
            .map_or_else(|| json!([]), |runtime| runtime.history().requests())
    }

    pub async fn sessions(&self) -> Value {
        self.active
            .lock()
            .await
            .as_ref()
            .map_or_else(|| json!([]), |runtime| runtime.history().sessions())
    }

    pub async fn clear(&self) -> Result<(), String> {
        if let Some(runtime) = self.active.lock().await.as_ref() {
            runtime.history().clear();
        }
        Ok(())
    }
}
