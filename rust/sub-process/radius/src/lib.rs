//! Per-instance RADIUS server. Credentials are private launch inputs.
mod access;
mod config;
mod engine;
mod network;
mod sessions;
pub mod wire;

use config::Config;
use engine::Engine;
use network::Listeners;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::{
    sync::{broadcast, Mutex},
    task::JoinSet,
};

const EVENT_CAPACITY: usize = 32;
const REQUEST_RECEIVED: u8 = 1;
pub const SERVER_STATUS: u8 = 2;
const HISTORY_CLEARED: u8 = 3;
const SESSION_UPDATED: u8 = 4;

pub fn validate(config: &Value) -> Result<(), String> {
    Config::parse(config).map(|_| ())
}

struct Active {
    status: Value,
    engine: Arc<Mutex<Engine>>,
    tasks: JoinSet<()>,
}

pub struct Radius {
    loopback: bool,
    active: Arc<Mutex<Option<Active>>>,
    events: broadcast::Sender<Value>,
}

impl Radius {
    pub fn new(loopback: bool) -> Self {
        Self {
            loopback,
            active: Arc::default(),
            events: broadcast::channel(EVENT_CAPACITY).0,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    pub async fn start(&self, config: Value) -> Result<(), String> {
        let mut active = self.active.lock().await;
        if active.is_some() {
            return Err("RADIUS 服务器已经启动".into());
        }
        let config = Config::parse(config)?;
        let (listeners, status) = Listeners::bind(&config, self.loopback)?;
        let engine = Arc::new(Mutex::new(Engine::new(config, self.events.clone())));
        self.status_event(&status);
        let tasks = listeners.run(&engine);
        *active = Some(Active {
            status,
            engine,
            tasks,
        });
        Ok(())
    }

    pub async fn stop(&self) -> Result<(), String> {
        let mut active = self.active.clone().lock_owned().await;
        let Some(mut old) = active.take() else {
            return Err("RADIUS 服务器未启动".into());
        };
        // Hold the lifecycle lock through socket release, even if the caller goes away.
        let events = self.events.clone();
        tokio::spawn(async move {
            old.tasks.shutdown().await;
            drop(old);
            let _ = events.send(json!({"type": SERVER_STATUS, "data": stopped()}));
            let _ = events.send(
                json!({"type": SESSION_UPDATED, "data": {"sessions": [], "sessionCount": 0}}),
            );
            drop(active);
        })
        .await
        .map_err(|_| "RADIUS 服务停止失败".to_owned())
    }

    fn status_event(&self, status: &Value) {
        let _ = self
            .events
            .send(json!({"type": SERVER_STATUS, "data": status}));
    }

    pub async fn snapshot(&self) -> Value {
        let active = self.active.lock().await;
        let Some(active) = active.as_ref() else {
            return stopped();
        };
        let mut result = active.status.clone();
        active.engine.lock().await.update_stats(&mut result);
        result
    }

    pub async fn requests(&self) -> Value {
        match self.active.lock().await.as_ref() {
            Some(active) => active.engine.lock().await.requests(),
            None => json!([]),
        }
    }

    pub async fn sessions(&self) -> Value {
        match self.active.lock().await.as_ref() {
            Some(active) => active.engine.lock().await.sessions(),
            None => json!([]),
        }
    }

    pub async fn clear(&self) -> Result<(), String> {
        if let Some(active) = self.active.lock().await.as_ref() {
            active.engine.lock().await.clear();
        }
        Ok(())
    }
}

fn stopped() -> Value {
    json!({"running": false, "status":"stopped", "requestCount":0, "sessionCount":0,
        "lastRequestAt":"-", "lastClient":"-", "enableAuth":false, "enableAccounting":false,
        "enableDynamicAuth":false, "enableIpv6":false})
}
