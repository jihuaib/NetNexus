//! One TFTP service per application instance, independent of the management API.
mod history;
mod network;
mod session;
mod wire;

use history::History;
use netnexus_transfer_fs::Root;
use network::Runtime;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc};
use tokio::sync::{broadcast, Mutex};

const MIN_LISTEN_PORT: u16 = 1;
const DEFAULT_PORT: u16 = 69;
const DEFAULT_TIMEOUT_SECS: u8 = 3;
const DEFAULT_RETRIES: u8 = 5;
const MAX_RETRIES: u8 = 20;

/// Event identifiers shared by the worker and host.
pub mod event {
    pub const TRANSFER_UPDATE: u8 = 1;
    pub const SERVER_STATUS: u8 = 2;
    pub const HISTORY_CLEARED: u8 = 3;
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    pub port: u16,
    pub root_dir: String,
    pub block_size: usize,
    pub timeout: u8,
    pub retries: u8,
    pub allow_read: bool,
    pub allow_write: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            root_dir: String::new(),
            block_size: wire::DEFAULT_BLOCK_SIZE,
            timeout: DEFAULT_TIMEOUT_SECS,
            retries: DEFAULT_RETRIES,
            allow_read: true,
            allow_write: true,
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.port < MIN_LISTEN_PORT {
            return Err(format!("监听端口范围应为 {MIN_LISTEN_PORT}-{}", u16::MAX));
        }
        if !Path::new(&self.root_dir).is_absolute() || self.root_dir.contains('\0') {
            return Err("请配置有效的根目录绝对路径".into());
        }
        if !wire::BLOCK_SIZES.contains(&self.block_size) {
            return Err(format!(
                "块大小范围应为 {}-{}",
                wire::BLOCK_SIZES.start(),
                wire::BLOCK_SIZES.end()
            ));
        }
        if !wire::TIMEOUT_SECS.contains(&self.timeout) {
            return Err(format!(
                "超时时间范围应为 {}-{} 秒",
                wire::TIMEOUT_SECS.start(),
                wire::TIMEOUT_SECS.end()
            ));
        }
        if self.retries > MAX_RETRIES {
            return Err(format!("重传次数范围应为 0-{MAX_RETRIES}"));
        }
        Ok(())
    }
}

pub struct Tftp {
    active: Arc<Mutex<Option<Runtime>>>,
    history: History,
    loopback: bool,
}

impl Tftp {
    pub fn new(loopback: bool) -> Self {
        Self {
            active: Default::default(),
            history: History::new(),
            loopback,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.history.events.subscribe()
    }

    pub async fn start(&self, config: Config) -> Result<(), String> {
        config.validate()?;
        let root = Root::open(&config.root_dir)
            .await
            .map_err(|_| "根目录不存在或无法访问")?;
        self.start_in(config, root).await
    }

    /// Use the directory handle authorized by the caller, without reopening its path.
    pub async fn start_in(&self, config: Config, root: Root) -> Result<(), String> {
        config.validate()?;
        let mut active = self.active.lock().await;
        if active.is_some() {
            return Err("TFTP服务器已经启动".into());
        }
        let sockets = network::bind(&config, self.loopback)?;
        let mut status = json!(config);
        status["status"] = json!("running");
        let _ = self
            .history
            .events
            .send(json!({"type": event::SERVER_STATUS, "data": status}));
        *active = Some(Runtime::run(sockets, config, root, self.history.clone()));
        Ok(())
    }

    pub async fn stop(&self) -> Result<(), String> {
        let mut active = self.active.clone().lock_owned().await;
        let Some(runtime) = active.take() else {
            return Err("TFTP服务器未启动".into());
        };
        let history = self.history.clone();
        // Finish closing every transfer socket even if the stop caller disconnects.
        tokio::spawn(async move {
            let port = runtime.server.config.port;
            runtime.stop().await;
            history.reset().await;
            let _ = history.events.send(json!({
                "type": event::SERVER_STATUS, "data": {"status":"stopped", "port": port}
            }));
            drop(active);
        })
        .await
        .map_err(|e| format!("TFTP服务器停止失败，{e}"))
    }

    pub async fn snapshot(&self) -> Value {
        let active = self.active.lock().await;
        json!({
            "running": active.is_some(),
            "status": if active.is_some() { "running" } else { "stopped" },
            "config": active.as_ref().map(|runtime| &runtime.server.config),
            "ipv6": active.as_ref().is_some_and(|runtime| runtime.ipv6),
            "stats": self.history.stats().await
        })
    }

    pub async fn transfers(&self) -> Value {
        let _guard = self.active.lock().await;
        self.history.list().await
    }

    pub async fn clear(&self) {
        let active = self.active.lock().await;
        if active.is_some() {
            self.history.clear().await;
        }
    }
}
