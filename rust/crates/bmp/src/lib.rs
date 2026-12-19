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
mod store;
mod topology;
mod write;

use anyhow::{anyhow, ensure, Result};
pub use external::BmpQuery;
pub use files::database_files;
use serde_json::{json, Value};
pub use settings::BmpSettings;
use std::{path::Path, sync::Arc};
use tokio::sync::Mutex;

type Emit = Arc<dyn Fn(&str, Value) + Send + Sync>;

#[derive(Clone)]
pub struct Bmp {
    db: store::Database,
    emit: Emit,
    server: Arc<Mutex<Option<runtime::Server>>>,
}

impl Bmp {
    pub fn new(directory: &Path, emit: Emit) -> Result<Self> {
        Ok(Self {
            db: store::Database::new(directory)?,
            emit,
            server: Arc::default(),
        })
    }

    pub async fn running(&self) -> bool {
        self.server.lock().await.is_some()
    }

    pub async fn shutdown(&self) {
        let mut guard = self.server.lock().await;
        if let Some(server) = guard.take() {
            server.stop().await;
            (self.emit)("bmp:runtimeChanged", json!({"running":false}));
        }
    }

    /// The core resolves user-selected profile IDs. Key material is confined to
    /// the listener and never copied to the stored configuration or the UI.
    pub async fn start_authenticated(&self, config: Value, auth: Value) -> Result<Value> {
        let mut guard = self.server.lock().await;
        ensure!(guard.is_none(), "BMP 服务已启动");
        let config = if config.is_null() {
            self.db.settings.get()
        } else {
            normalize(&config)?
        };
        ensure!(config["authType"] == auth["authType"], "BMP 认证方式不匹配");
        netnexus_tcp_auth::validate(&auth)?;
        *guard = Some(runtime::Server::start(
            self.db.clone(),
            config.clone(),
            self.emit.clone(),
            auth,
        )?);
        (self.emit)("bmp:runtimeChanged", json!({"running":true}));
        Ok(config)
    }

    pub async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value> {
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
                let kind = serde_json::from_value(first)?;
                let input = args.into_iter().nth(1).unwrap_or_default();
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

fn normalize(config: &Value) -> Result<Value> {
    ensure!(config.is_object(), "无效的 BMP 配置");
    let integer = |key: &str, default: u64, min: u64, max: u64| {
        if config.get(key).is_none() {
            return Ok(default);
        }
        number(&config[key])
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(|| anyhow!("BMP 配置项 {key} 超出范围"))
    };
    let refresh_ms = integer("persistenceRefreshTimeoutMs", 1_800_000, 0, 86_400_000)?.max(60_000);
    let port = integer("port", 1790, 1, 65535)?;
    let threads = integer("threadCount", 4, 1, 16)?;
    let draft = integer("bmpV4TlvDraft", 20, 19, 20)?;
    let marking = integer(
        "pathMarkingTlvType",
        if draft == 20 { 8 } else { 5 },
        1,
        16383,
    )?;
    let source_type = integer("sourceInstanceTlvType", 0, 0, 65535)?;
    let template = config["sourceInstanceTemplate"].as_str().unwrap_or("h3c");
    let custom = config["sourceInstanceCustomTemplate"]
        .as_str()
        .unwrap_or("bgp instance name:{instance}");
    ensure!(
        matches!(template, "fullValue" | "h3c" | "custom")
            && custom.len() <= 1024
            && (template != "custom"
                || custom.matches("{instance}").count() == 1
                    && !custom.chars().any(char::is_control)),
        "无效的 BMP 实例模板"
    );
    let mode = if let Some(value) = config.get("authType") {
        value.as_str().unwrap_or("")
    } else {
        "none"
    };
    ensure!(
        matches!(mode, "none" | "tcp-ao" | "tcp-md5"),
        "无效的 BMP 认证方式"
    );
    let ids = |name: &str, active: bool| -> Result<Vec<String>> {
        if !active {
            return Ok(Vec::new());
        }
        let values = config[name]
            .as_array()
            .filter(|a| (1..=32).contains(&a.len()))
            .ok_or_else(|| anyhow!("请选择 1-32 个 TCP 认证配置"))?;
        let mut result = Vec::new();
        for value in values {
            let id = value.as_str().unwrap_or("").trim().to_owned();
            ensure!(
                !id.is_empty() && id.len() <= 256 && !result.contains(&id),
                "TCP 认证配置标识无效或重复"
            );
            result.push(id);
        }
        Ok(result)
    };
    let ao = ids("tcpAoProfileIds", mode == "tcp-ao")?;
    let md5 = ids("tcpMd5ProfileIds", mode == "tcp-md5")?;
    Ok(
        json!({"port":port.to_string(),"threadCount":threads,"bmpV4TlvDraft":draft,
        "persistenceRefreshTimeoutMs":refresh_ms,"pathMarkingTlvType":marking,"sourceInstanceTemplate":template,"sourceInstanceTlvType":source_type,
        "sourceInstanceCustomTemplate":custom,"persistenceEnabled":true,"authType":mode,"tcpAoProfileIds":ao,"tcpMd5ProfileIds":md5}),
    )
}
