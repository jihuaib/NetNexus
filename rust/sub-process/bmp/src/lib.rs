//! Native BMP collector shared by the desktop and headless service.
mod analysis;
mod catalog;
mod external;
mod files;
mod ingest;
mod refresh;
mod routes;
mod runtime;
mod settings;
mod sql_trace;
mod store;
mod topology;
mod write;

use anyhow::{ensure, Result};
pub use external::BmpQuery;
pub use files::database_files;
use serde_json::{json, Value};
pub use settings::BmpSettings;
use std::{path::Path, sync::Arc};
use tokio::sync::Mutex;

type Emit = Arc<dyn Fn(&str, Value) + Send + Sync>;

// Database errors can contain SQL, JSON errors can quote user input, and job
// errors can carry panic payloads. Keep the category and safe error codes.
fn failure_reason(error: &anyhow::Error) -> String {
    if let Some(sqlite) = error.downcast_ref::<rusqlite::Error>() {
        return sqlite.sqlite_error().map_or_else(
            || "SQLite 数据读写失败".into(),
            |code| format!("SQLite {:?} ({})", code.code, code.extended_code),
        );
    }
    if let Some(io) = error.downcast_ref::<std::io::Error>() {
        return format!("I/O {:?}", io.kind());
    }
    if let Some(json) = error.downcast_ref::<serde_json::Error>() {
        return format!("JSON {:?}", json.classify());
    }
    if error.is::<tokio::task::JoinError>() {
        return "工作任务异常退出".into();
    }
    error
        .downcast_ref::<&'static str>()
        .copied()
        .unwrap_or("无效的数据或运行状态")
        .into()
}

#[derive(Clone)]
pub struct Bmp {
    db: store::Database,
    emit: Emit,
    server: Arc<Mutex<Option<runtime::Server>>>,
}

impl Bmp {
    pub fn new(directory: &Path, emit: Emit) -> Result<Self> {
        Ok(Self {
            db: store::Database::new(directory).inspect_err(|error| {
                tracing::error!(reason = %failure_reason(error), "BMP 持久化初始化失败");
            })?,
            emit,
            server: Arc::default(),
        })
    }

    pub async fn running(&self) -> bool {
        self.server.lock().await.is_some()
    }

    pub async fn shutdown(&self) {
        let mut guard = self.server.lock().await;
        Self::stop(&mut guard, &self.emit).await;
    }

    async fn stop(current: &mut Option<runtime::Server>, emit: &Emit) {
        if let Some(server) = current.take() {
            tracing::info!("正在停止 BMP 服务，排空客户端和持久化任务");
            let state = if let Some(code) = server.stop().await {
                let reason = match code {
                    "TCP_AO_KEYS_EXPIRED" => "TCP-AO 发送密钥已过期且没有可用的后继密钥",
                    "TCP_AO_CLOCK_ROLLBACK" => "检测到系统时间回拨",
                    "TCP_AO_CLOCK_UNAVAILABLE" => "无法读取系统时间",
                    "TCP_AO_RELOAD_FAILED" => "TCP-AO 密钥热更新失败且无法回滚",
                    "TCP_AO_ROTATION_FAILED" => "TCP-AO 密钥轮换失败",
                    _ => "BMP 监听任务异常退出",
                };
                tracing::error!(code, reason, "BMP 服务已安全停止");
                json!({"running":false,"unexpected":true,"code":code,"reason":format!("{reason}，BMP 服务已安全停止")})
            } else {
                tracing::info!("BMP 服务已停止");
                json!({"running":false})
            };
            emit("bmp:runtimeChanged", state);
        }
    }

    /// The core resolves user-selected profile IDs. Key material is confined to
    /// the listener and never copied to the stored configuration or the UI.
    pub async fn start_authenticated(&self, config: Value, auth: Value) -> Result<Value> {
        self.start(config, auth).await.inspect_err(|error| {
            tracing::error!(reason = %failure_reason(error), "BMP 服务启动失败");
        })
    }

    async fn start(&self, config: Value, auth: Value) -> Result<Value> {
        let mut guard = self.server.lock().await;
        ensure!(guard.is_none(), "BMP 服务已启动");
        let config = if config.is_null() {
            self.db.settings.get()
        } else {
            settings::normalize(&config)?
        };
        ensure!(config["authType"] == auth["authType"], "BMP 认证方式不匹配");
        netnexus_tcp_auth::validate(&auth)?;
        tracing::info!(
            port = number(&config["port"]),
            auth_type = config["authType"].as_str(),
            threads = number(&config["threadCount"]),
            bmp_v4_tlv_draft = number(&config["bmpV4TlvDraft"]),
            path_marking_tlv_type = number(&config["pathMarkingTlvType"]),
            refresh_timeout_ms = number(&config["persistenceRefreshTimeoutMs"]),
            "正在启动 BMP 服务"
        );
        let owner = Arc::downgrade(&self.server);
        let emit = self.emit.clone();
        *guard = Some(runtime::Server::start(
            self.db.clone(),
            config.clone(),
            self.emit.clone(),
            auth,
            move |failed| {
                // A manual stop can race a key expiry. Drain exactly once and
                // never stop a later generation of the same collector.
                tokio::spawn(async move {
                    let Some(owner) = owner.upgrade() else {
                        return;
                    };
                    let mut guard = owner.lock().await;
                    if guard.as_ref().is_some_and(|server| server.id() == failed) {
                        Self::stop(&mut guard, &emit).await;
                    }
                });
            },
        )?);
        tracing::info!("BMP 服务启动成功");
        (self.emit)("bmp:runtimeChanged", json!({"running":true}));
        Ok(config)
    }

    pub async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value> {
        self.dispatch(method, args).await.inspect_err(|error| {
            if method != "startBmp" {
                tracing::error!(method, reason = %failure_reason(error), "BMP 操作失败");
            }
        })
    }

    async fn dispatch(&self, method: &str, args: Vec<Value>) -> Result<Value> {
        if method == "reloadTcpAo" {
            let guard = self.server.lock().await;
            let server = guard
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("BMP 服务未启动"))?;
            return server
                .reload(args.into_iter().next().unwrap_or_default())
                .await;
        }
        let first = args.first().cloned().unwrap_or(Value::Null);
        let db = self.db.clone();
        let emit = self.emit.clone();
        match method {
            "startBmp" => {
                self.start_authenticated(first, json!({"authType":"none"}))
                    .await
            }
            "stopBmp" => {
                self.shutdown().await;
                Ok(Value::Null)
            }
            "saveBmpConfig" | "deletePersistenceDatabase" => {
                let guard = self.server.lock().await;
                ensure!(guard.is_none(), "请先停止 BMP 服务");
                let delete = method == "deletePersistenceDatabase";
                tokio::task::spawn_blocking(move || {
                    if delete {
                        db.delete()
                    } else {
                        db.settings.save(&first)
                    }
                })
                .await?
            }
            "deleteClientData" | "purgeStaleBgpRoutes" | "purgeStaleBgpInstanceRoutes" => {
                let guard = self.server.lock().await;
                let method = method.to_owned();
                if let Some(server) = guard.as_ref() {
                    server.mutate(method, args).await
                } else {
                    tokio::task::spawn_blocking(move || {
                        let src = db.mutation_source(&first)?;
                        db.mutate(None, &src, &method, &args, &emit)
                    })
                    .await?
                }
            }
            "getPersistenceStatus" => {
                let guard = self.server.lock().await;
                db.status(guard.is_some(), guard.as_ref().map(runtime::Server::status))
            }
            "getExternalQuery" => {
                let mut query = args.into_iter();
                let [kind, input] = std::array::from_fn(|_| query.next().unwrap_or_default());
                let kind = serde_json::from_value(kind)?;
                let threads = self
                    .server
                    .lock()
                    .await
                    .as_ref()
                    .map(runtime::Server::status);
                tokio::task::spawn_blocking(move || db.external(kind, &input, threads)).await?
            }
            _ => {
                let running = self.running().await;
                let method = method.to_owned();
                tokio::task::spawn_blocking(move || db.query(&method, &args, running, &emit))
                    .await?
            }
        }
    }
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}
