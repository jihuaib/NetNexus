//! Local Syslog receiver. History and delivery are scoped to a single service instance.
mod framing;
mod history;
mod network;
mod parser;

use history::{History, Sink};
use network::{Runtime, Sockets};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{ops::RangeInclusive, sync::Arc};
use tokio::sync::{broadcast, Mutex};

const MIN_LISTEN_PORT: u16 = 1;
const DEFAULT_PORT: u16 = 514;
const DEFAULT_MESSAGE_BYTES: usize = 8192;
const MESSAGE_LENGTHS: RangeInclusive<usize> = 128..=u16::MAX as usize;
const EVENT_CAPACITY: usize = 256;

/// Event identifiers shared by the worker and host.
pub mod event {
    pub const MESSAGE_RECEIVED: u8 = 1;
    pub const SERVER_STATUS: u8 = 2;
    pub const HISTORY_CLEARED: u8 = 3;
    pub const STATS_UPDATED: u8 = 4;
}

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
            port: DEFAULT_PORT,
            enable_udp: true,
            enable_tcp: true,
            max_message_length: DEFAULT_MESSAGE_BYTES,
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.port < MIN_LISTEN_PORT {
            return Err(format!("监听端口范围应为 {MIN_LISTEN_PORT}-{}", u16::MAX));
        }
        if !self.enable_udp && !self.enable_tcp {
            return Err("请至少启用 UDP 或 TCP 一种传输协议".into());
        }
        if !MESSAGE_LENGTHS.contains(&self.max_message_length) {
            return Err(format!(
                "单条消息最大长度范围应为 {}-{} 字节",
                MESSAGE_LENGTHS.start(),
                MESSAGE_LENGTHS.end()
            ));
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
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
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
            .send(json!({"type": event::SERVER_STATUS, "data": status}));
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
                "type": event::SERVER_STATUS,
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
