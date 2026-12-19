//! Local Syslog receiver. History and delivery are scoped to a single service instance.
mod framing;
mod history;
mod network;
mod parser;

use history::{History, Sink};
use network::{Runtime, Sockets};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::{broadcast, Mutex};

const SERVER_STATUS: u8 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    pub port: u16,
    pub enable_udp: bool,
    pub enable_tcp: bool,
    pub max_message_length: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: 514,
            enable_udp: true,
            enable_tcp: true,
            max_message_length: 8192,
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.port == 0 {
            return Err("监听端口范围应为 1-65535".into());
        }
        if !self.enable_udp && !self.enable_tcp {
            return Err("请至少启用 UDP 或 TCP 一种传输协议".into());
        }
        if !(128..=65535).contains(&self.max_message_length) {
            return Err("单条消息最大长度范围应为 128-65535 字节".into());
        }
        Ok(())
    }
}

struct State {
    active: Option<(Config, Runtime)>,
    sink: Sink,
}

pub struct Syslog {
    state: Arc<Mutex<State>>,
    events: broadcast::Sender<Value>,
    loopback: bool,
}

impl Default for Syslog {
    fn default() -> Self {
        Self::new()
    }
}

impl Syslog {
    pub fn new() -> Self {
        let (events, _) = broadcast::channel(256);
        let sink = Sink {
            history: Arc::default(),
            events: events.clone(),
            limit: Config::default().max_message_length,
        };
        Self {
            state: Arc::new(Mutex::new(State { active: None, sink })),
            events,
            loopback: false,
        }
    }

    /// Restrict both address families to their local loopback interfaces.
    pub fn loopback() -> Self {
        Self {
            loopback: true,
            ..Self::new()
        }
    }

    /// Slow consumers receive a Lagged error. They can resync from snapshot and list.
    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    pub async fn start(&self, config: Config) -> Result<Value, String> {
        config.validate()?;
        let mut state = self.state.lock().await;
        if state.active.is_some() {
            return Err("Syslog服务器已经启动".into());
        }
        let sockets = Sockets::bind(&config, self.loopback)?;
        state.sink.limit = config.max_message_length;
        state.sink.history = Arc::new(Mutex::new(History::default()));
        let mut result = json!(config);
        result["messageCount"] = json!(0);
        result["totalReceived"] = json!(0);
        let mut status = result.clone();
        status["status"] = json!("running");
        let _ = self
            .events
            .send(json!({"type": SERVER_STATUS, "data": status}));
        state.active = Some((config, sockets.run(&state.sink)));
        Ok(result)
    }

    pub async fn stop(&self) -> Result<Value, String> {
        let mut state = self.state.clone().lock_owned().await;
        let Some((config, runtime)) = state.active.take() else {
            return Err("Syslog服务器未启动".into());
        };
        // Keep the lifecycle lock until all readers have exited, even if the caller
        // disconnects while waiting. A restart cannot overlap the old listeners.
        tokio::spawn(async move {
            runtime.stop().await;
            let mut history = state.sink.history.lock().await;
            history.clear();
            let _ = state.sink.events.send(json!({
                "type": SERVER_STATUS,
                "data": {
                    "status": "stopped",
                    "port": config.port,
                    "messageCount": 0,
                    "totalReceived": history.stats()["totalReceived"]
                }
            }));
        })
        .await
        .map_err(|error| format!("Syslog服务器停止失败，{error}"))?;
        Ok(Value::Null)
    }

    pub async fn snapshot(&self) -> Value {
        let state = self.state.lock().await;
        let stats = state.sink.history.lock().await.stats();
        let active = state.active.as_ref();
        json!({
            "running": active.is_some(),
            "status": if active.is_some() { "running" } else { "stopped" },
            "config": active.map(|(config, _)| config),
            "stats": stats,
            "ipv6": {
                "udp": active.is_some_and(|(_, runtime)| runtime.udp6),
                "tcp": active.is_some_and(|(_, runtime)| runtime.tcp6),
            }
        })
    }

    pub async fn list(&self, query: Value) -> Value {
        self.state
            .lock()
            .await
            .sink
            .history
            .lock()
            .await
            .list(&query)
    }

    pub async fn detail(&self, id: u64) -> Option<Value> {
        self.state.lock().await.sink.history.lock().await.detail(id)
    }

    pub async fn clear(&self) -> Value {
        let state = self.state.lock().await;
        if state.active.is_some() {
            state.sink.clear().await;
        }
        Value::Null
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_validation_and_json_defaults() {
        let defaults: Config = serde_json::from_value(json!({})).unwrap();
        assert_eq!(
            json!(defaults),
            json!({"port":514, "enableUdp":true, "enableTcp":true, "maxMessageLength":8192})
        );
        for config in [
            json!({"port":0}),
            json!({"enableUdp":false,"enableTcp":false}),
            json!({"maxMessageLength":127}),
            json!({"maxMessageLength":65536}),
        ] {
            assert!(serde_json::from_value::<Config>(config)
                .unwrap()
                .validate()
                .is_err());
        }
        assert!(serde_json::from_value::<Config>(json!({"port":65536})).is_err());
    }
}
