//! Dual-stack time server and bounded operator history.
mod network;
mod wire;

use netnexus_contracts::process::EVENT_CAPACITY;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::VecDeque, sync::Arc};
use tokio::{
    sync::{broadcast, Mutex},
    task::JoinSet,
};

const REQUEST_RECEIVED: u8 = 1;
pub const SERVER_STATUS: u8 = 2;
const HISTORY_CLEARED: u8 = 3;
const HISTORY_LIMIT: usize = 200;
const CLOCK_PRECISION: i8 = -20;
const MAX_STRATUM: u8 = 15;
const MAX_OFFSET_MS: f64 = 86_400_000.0;

#[derive(Deserialize, Clone)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Config {
    port: u16,
    stratum: u8,
    reference_id: String,
    time_offset_ms: f64,
    root_delay_ms: f64,
    root_dispersion_ms: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: 123,
            stratum: 8,
            reference_id: "LOCL".into(),
            time_offset_ms: 0.,
            root_delay_ms: 0.,
            root_dispersion_ms: 0.,
        }
    }
}

impl Config {
    fn parse(input: &Value) -> Result<Self, String> {
        let config: Self = serde_json::from_value(input.clone()).map_err(|_| "NTP 配置格式无效")?;
        if config.port == 0 {
            return Err("监听端口范围为 1-65535".into());
        }
        if !(1..=MAX_STRATUM).contains(&config.stratum) {
            return Err("Stratum 范围为 1-15".into());
        }
        if config.reference_id.trim().is_empty()
            || config.reference_id.len() > wire::REFERENCE_ID.len()
            || !config
                .reference_id
                .bytes()
                .all(|c| (b' '..=b'~').contains(&c))
        {
            return Err("Reference ID 需为 1-4 位可打印 ASCII 字符".into());
        }
        if config.time_offset_ms.abs() > MAX_OFFSET_MS
            || config.root_delay_ms < 0.
            || config.root_dispersion_ms < 0.
        {
            return Err("时间偏移须在一天内，根延迟和根离散度不能为负数".into());
        }
        Ok(config)
    }
}

pub fn validate(input: &Value) -> Result<(), String> {
    Config::parse(input).map(drop)
}

#[derive(Default)]
struct History {
    next_id: u64,
    rows: VecDeque<Value>,
}

impl History {
    fn stats(&self) -> Value {
        let last = self.rows.front();
        json!({
            "requestCount": self.rows.len(),
            "lastRequestAt": last.map_or("-", |v| v["timestamp"].as_str().unwrap_or("-")),
            "lastClient": last.map(|v| format!("{}:{}", v["clientAddress"].as_str().unwrap_or("-"), v["clientPort"])).unwrap_or_else(|| "-".into())
        })
    }
}

struct State {
    history: Mutex<History>,
    events: broadcast::Sender<Value>,
}

impl State {
    async fn record(&self, mut record: Value) {
        let mut history = self.history.lock().await;
        history.next_id += 1;
        record["id"] = history.next_id.into();
        history.rows.push_front(record);
        history.rows.truncate(HISTORY_LIMIT);
        let _ = self.events.send(json!({
            "type": REQUEST_RECEIVED, "data": history.rows.front(), "stats": history.stats()
        }));
    }
}

#[derive(Default)]
struct Listeners {
    config: Option<Config>,
    tasks: JoinSet<()>,
}

pub struct Ntp {
    loopback: bool,
    listeners: Mutex<Listeners>,
    state: Arc<State>,
}

impl Ntp {
    pub fn new(loopback: bool) -> Self {
        Self {
            loopback,
            listeners: Mutex::default(),
            state: Arc::new(State {
                events: broadcast::channel(EVENT_CAPACITY).0,
                history: Mutex::default(),
            }),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.state.events.subscribe()
    }

    async fn status(&self, servers: &Listeners) -> Value {
        let mut data = self.state.history.lock().await.stats();
        let running = servers.config.is_some();
        data["running"] = running.into();
        data["status"] = if running { "running" } else { "stopped" }.into();
        if let Some(config) = &servers.config {
            data["port"] = config.port.into();
            data["referenceId"] = config.reference_id.clone().into();
            data["stratum"] = config.stratum.into();
            data["timeOffsetMs"] = config.time_offset_ms.into();
        }
        data
    }

    pub async fn snapshot(&self) -> Value {
        self.status(&*self.listeners.lock().await).await
    }

    async fn notify(&self, listeners: &Listeners) {
        let _ = self
            .state
            .events
            .send(json!({"type": SERVER_STATUS, "data": self.status(listeners).await}));
    }

    pub async fn start(&self, input: Value) -> Result<(), String> {
        let config = Config::parse(&input)?;
        let mut listeners = self.listeners.lock().await;
        if listeners.config.is_some() {
            return Err("NTP 服务已启动".into());
        }
        let sockets = network::bind(self.loopback, config.port)?;
        listeners.config = Some(config.clone());
        self.notify(&listeners).await;
        for socket in sockets {
            listeners
                .tasks
                .spawn(network::serve(socket, config.clone(), self.state.clone()));
        }
        Ok(())
    }

    pub async fn stop(&self) -> Result<(), String> {
        let mut listeners = self.listeners.lock().await;
        if listeners.config.take().is_some() {
            listeners.tasks.shutdown().await;
            *self.state.history.lock().await = History::default();
            self.notify(&listeners).await;
        }
        Ok(())
    }

    pub async fn requests(&self) -> Value {
        json!(self.state.history.lock().await.rows)
    }

    pub async fn clear(&self) -> Result<(), String> {
        let mut history = self.state.history.lock().await;
        history.rows.clear();
        let _ = self
            .state
            .events
            .send(json!({"type":HISTORY_CLEARED, "data":null, "stats":history.stats()}));
        Ok(())
    }
}
