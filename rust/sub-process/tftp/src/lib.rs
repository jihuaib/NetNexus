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

const SERVER_STATUS: u8 = 2;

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
            port: 69,
            root_dir: String::new(),
            block_size: wire::DEFAULT_BLOCK_SIZE,
            timeout: 3,
            retries: 5,
            allow_read: true,
            allow_write: true,
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.port == 0 {
            return Err("监听端口范围应为 1-65535".into());
        }
        if !Path::new(&self.root_dir).is_absolute() || self.root_dir.contains('\0') {
            return Err("请配置有效的根目录绝对路径".into());
        }
        if !wire::BLOCK_SIZES.contains(&self.block_size) {
            return Err("块大小范围应为 8-65464".into());
        }
        if self.timeout == 0 {
            return Err("超时时间范围应为 1-255 秒".into());
        }
        if self.retries > 20 {
            return Err("重传次数范围应为 0-20".into());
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
            .send(json!({"type": SERVER_STATUS, "data": status}));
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
                "type": SERVER_STATUS, "data": {"status":"stopped", "port": port}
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
