//! Serialize transitions within each protocol. A dropped HTTP request must not
//! cancel a bind, database commit or shutdown halfway through the operation.
use crate::profiles;
use crate::{events::Events, Error};
use netnexus_bgp::Bgp;
use netnexus_bmp::Bmp;
use netnexus_storage::Secrets;
use serde_json::{json, Value};
use std::{collections::HashMap, path::Path, sync::Arc};
use tokio::sync::{watch, RwLock};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Bgp,
    Bmp,
}

impl Protocol {
    fn config(self) -> &'static str {
        match self {
            Self::Bgp => "BgpConfig",
            Self::Bmp => "BmpConfig",
        }
    }
}

#[derive(Clone)]
enum Driver {
    Bgp(Bgp),
    Bmp(Bmp, Secrets),
}

impl Driver {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Error> {
        match self {
            Driver::Bgp(bgp) => bgp.call(method, args).await,
            Driver::Bmp(bmp, secrets) => {
                let config = || bmp.call("loadBmpConfig", vec![]);
                match method {
                    "loadTcpAoSettings" | "saveTcpAoSettings" | "loadTcpMd5Settings"
                    | "saveTcpMd5Settings" => {
                        if method.starts_with("save") && bmp.running().await {
                            return Err(Error::Invalid("修改 TCP 认证前请先停止 BMP 服务".into()));
                        }
                        let current = config().await.map_err(Error::Internal)?;
                        profiles::settings(
                            secrets,
                            &current,
                            method.ends_with("AoSettings"),
                            args.first(),
                        )
                    }
                    "startBmp" | "saveBmpConfig" => {
                        let config = args
                            .into_iter()
                            .next()
                            .ok_or_else(|| Error::Invalid("缺少 BMP 配置".into()))?;
                        let auth = profiles::credentials(secrets, &config)
                            .map_err(|err| Error::Invalid(err.to_string()))?;
                        if method == "startBmp" {
                            bmp.start_authenticated(config, auth).await
                        } else {
                            bmp.call(method, vec![config]).await
                        }
                    }
                    _ => bmp.call(method, args).await,
                }
            }
        }
        .map_err(|e| Error::Invalid(e.to_string()))
    }

    async fn running(&self) -> bool {
        match self {
            Driver::Bgp(bgp) => bgp.running().await,
            Driver::Bmp(bmp, _) => bmp.running().await,
        }
    }
}

struct Controller {
    driver: Driver,
    // Revisions are scoped to the instance and to each configuration document.
    // Credentials rotate with the instance, so no old writer survives a restart.
    revisions: RwLock<HashMap<String, u64>>,
    stopping: watch::Receiver<bool>,
}

enum Operation {
    Request(String, Vec<Value>),
    Config {
        name: String,
        update: Option<(u64, Value)>,
    },
    SetRunning {
        protocol: Protocol,
        running: bool,
        revision: u64,
    },
}

impl Controller {
    async fn run(self: Arc<Self>, op: Operation) -> Result<Value, Error> {
        // A route analysis uses its own SQLite snapshot. Let monitor reads progress
        // in parallel, but drain the readers before deleting a database or stopping.
        let op = match op {
            Operation::Request(method, args) if method.starts_with("get") => {
                let _reader = self.revisions.read().await;
                if *self.stopping.borrow() {
                    return Err(Error::Stopping);
                }
                return self.driver.call(&method, args).await;
            }
            update => update,
        };
        let mut revisions = self.revisions.write().await;
        if *self.stopping.borrow() {
            return Err(Error::Stopping);
        }
        match op {
            Operation::Request(method, args) => self.driver.call(&method, args).await,
            Operation::Config { name, update } => {
                let revision = revisions.get(&name).copied().unwrap_or_default();
                if let Some((expected, config)) = update {
                    if revision != expected {
                        return Err(Error::StaleRevision);
                    }
                    if !config.is_object() {
                        return Err(Error::Invalid("配置必须为对象".into()));
                    }
                    if matches!(name.as_str(), "BgpConfig" | "BmpConfig")
                        && self.driver.running().await
                    {
                        return Err(Error::Invalid("请先停止协议服务再修改配置".into()));
                    }
                    let next = revision.checked_add(1).ok_or(Error::StaleRevision)?;
                    self.driver
                        .call(&format!("save{name}"), vec![config])
                        .await?;
                    revisions.insert(name, next);
                    Ok(json!({"revision":next}))
                } else {
                    let config = self.driver.call(&format!("load{name}"), vec![]).await?;
                    Ok(json!({"revision":revision,"config":config}))
                }
            }
            Operation::SetRunning {
                protocol,
                running,
                revision,
            } => {
                let name = protocol.config();
                if revisions.get(name).copied().unwrap_or_default() != revision {
                    return Err(Error::StaleRevision);
                }
                if self.driver.running().await != running {
                    let action = match (protocol, running) {
                        (Protocol::Bgp, true) => "startBgp",
                        (Protocol::Bgp, false) => "stopBgp",
                        (Protocol::Bmp, true) => "startBmp",
                        (Protocol::Bmp, false) => "stopBmp",
                    };
                    let args = if running {
                        let config = self.driver.call(&format!("load{name}"), vec![]).await?;
                        if !config.is_object() {
                            return Err(Error::Invalid("请先保存协议配置".into()));
                        }
                        vec![config]
                    } else {
                        vec![]
                    };
                    self.driver.call(action, args).await?;
                }
                Ok(json!({"running":self.driver.running().await,"revision":revision}))
            }
        }
    }
}

pub struct Routing {
    bgp: Arc<Controller>,
    bmp: Arc<Controller>,
}

impl Routing {
    pub(crate) fn new(
        directory: &Path,
        events: Arc<Events>,
        stopping: watch::Receiver<bool>,
    ) -> anyhow::Result<Self> {
        let emit = Arc::new(move |name: &str, data: Value| events.routing(name, data));
        let controller = |driver| {
            Arc::new(Controller {
                driver,
                revisions: RwLock::with_max_readers(HashMap::new(), 4),
                stopping: stopping.clone(),
            })
        };
        Ok(Self {
            bgp: controller(Driver::Bgp(Bgp::new(directory, emit.clone())?)),
            bmp: controller(Driver::Bmp(
                Bmp::new(directory, emit)?,
                Secrets::new(directory),
            )),
        })
    }

    async fn run(&self, protocol: Protocol, op: Operation) -> Result<Value, Error> {
        let controller = match protocol {
            Protocol::Bgp => &self.bgp,
            Protocol::Bmp => &self.bmp,
        };
        tokio::spawn(controller.clone().run(op))
            .await
            .map_err(anyhow::Error::from)?
    }

    pub async fn config(
        &self,
        protocol: Protocol,
        name: String,
        update: Option<(u64, Value)>,
    ) -> Result<Value, Error> {
        self.run(protocol, Operation::Config { name, update }).await
    }

    pub async fn set_running(
        &self,
        protocol: Protocol,
        running: bool,
        revision: u64,
    ) -> Result<Value, Error> {
        self.run(
            protocol,
            Operation::SetRunning {
                protocol,
                running,
                revision,
            },
        )
        .await
    }

    pub async fn request(
        &self,
        protocol: Protocol,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Value, Error> {
        self.run(protocol, Operation::Request(method.to_owned(), args))
            .await
    }

    pub async fn running(&self) -> bool {
        self.bgp.driver.running().await || self.bmp.driver.running().await
    }

    pub(crate) async fn shutdown(&self) {
        let stop = |controller: Arc<Controller>| async move {
            let _guard = controller.revisions.write().await;
            match &controller.driver {
                Driver::Bgp(bgp) => bgp.shutdown().await,
                Driver::Bmp(bmp, _) => bmp.shutdown().await,
            }
        };
        tokio::join!(stop(self.bgp.clone()), stop(self.bmp.clone()));
    }
}
