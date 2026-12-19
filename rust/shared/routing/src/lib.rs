//! Serialize transitions within each protocol. A dropped HTTP request must not
//! cancel a bind, database commit or shutdown halfway through the operation.
mod profiles;
mod settings;

use netnexus_bgp::Bgp;
use netnexus_bmp::Bmp;
use netnexus_storage::Secrets;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{watch, RwLock};

pub use netnexus_bmp::BmpQuery;
pub use netnexus_contracts::Error;

type Emit = Arc<dyn Fn(&str, Value) + Send + Sync>;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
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
    Settings(Protocol, PathBuf),
}

impl Driver {
    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Error> {
        match self {
            Driver::Settings(protocol, directory) => {
                let (protocol, directory, method) =
                    (*protocol, directory.clone(), method.to_owned());
                tokio::task::spawn_blocking(move || {
                    settings::call(protocol, &directory, &method, args.first())
                })
                .await
                .map_err(anyhow::Error::from)?
            }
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
            Driver::Settings(..) => false,
            Driver::Bgp(bgp) => bgp.running().await,
            Driver::Bmp(bmp, _) => bmp.running().await,
        }
    }
}

// The configuration version map is the only state transferred on normal
// start/stop. The host never receives a handle to a routing database.
#[derive(Clone, Serialize, Deserialize)]
pub struct RoutingRevisions {
    // A crash invalidates old revisions. A clean handoff preserves them.
    initial: u64,
    documents: HashMap<String, u64>,
}

impl RoutingRevisions {
    pub fn new(generation: u64) -> anyhow::Result<Self> {
        // Revisions must be exact JSON numbers in the shared renderer.
        anyhow::ensure!(generation < (1 << 21), "路由服务重启次数超出范围");
        Ok(Self {
            initial: generation << 32,
            documents: HashMap::new(),
        })
    }

    fn get(&self, name: &str) -> u64 {
        self.documents.get(name).copied().unwrap_or(self.initial)
    }
}

struct Controller {
    driver: Driver,
    revisions: RwLock<RoutingRevisions>,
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
                let revision = revisions.get(&name);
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
                    if revision as u32 == u32::MAX {
                        return Err(Error::StaleRevision);
                    }
                    let next = revision + 1;
                    self.driver
                        .call(&format!("save{name}"), vec![config])
                        .await?;
                    revisions.documents.insert(name, next);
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
                if revisions.get(name) != revision {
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
    controllers: HashMap<Protocol, Arc<Controller>>,
}

impl Routing {
    /// Open both protocols for an embedded service.
    pub fn new(
        directory: &Path,
        emit: Emit,
        stopping: watch::Receiver<bool>,
    ) -> anyhow::Result<Self> {
        Self::open(
            &[Protocol::Bgp, Protocol::Bmp],
            directory,
            Some(emit),
            0,
            stopping,
        )
    }

    /// Open only the protocol assigned to this worker.
    pub fn single(
        protocol: Protocol,
        directory: &Path,
        emit: Emit,
        generation: u64,
        stopping: watch::Receiver<bool>,
    ) -> anyhow::Result<Self> {
        Self::open(&[protocol], directory, Some(emit), generation, stopping)
    }

    pub fn disabled() -> Self {
        Self {
            controllers: HashMap::new(),
        }
    }

    /// Access settings and file metadata while the host owns stopped protocols.
    pub fn settings(directory: &Path, stopping: watch::Receiver<bool>) -> anyhow::Result<Self> {
        Self::open(
            &[Protocol::Bgp, Protocol::Bmp],
            directory,
            None,
            0,
            stopping,
        )
    }

    fn open(
        protocols: &[Protocol],
        directory: &Path,
        emit: Option<Emit>,
        generation: u64,
        stopping: watch::Receiver<bool>,
    ) -> anyhow::Result<Self> {
        let mut controllers = HashMap::new();
        for &protocol in protocols {
            let driver = match (&emit, protocol) {
                (None, _) => Driver::Settings(protocol, directory.to_owned()),
                (Some(emit), Protocol::Bgp) => Driver::Bgp(Bgp::new(directory, emit.clone())?),
                (Some(emit), Protocol::Bmp) => {
                    Driver::Bmp(Bmp::new(directory, emit.clone())?, Secrets::new(directory))
                }
            };
            controllers.insert(
                protocol,
                Arc::new(Controller {
                    driver,
                    revisions: RwLock::with_max_readers(RoutingRevisions::new(generation)?, 4),
                    stopping: stopping.clone(),
                }),
            );
        }
        Ok(Self { controllers })
    }

    fn controller(&self, protocol: Protocol) -> Result<&Arc<Controller>, Error> {
        self.controllers
            .get(&protocol)
            .ok_or_else(|| Error::Invalid("当前进程未启用此路由协议".into()))
    }

    /// Drain writes and reject stale requests before creating a new process.
    pub async fn revisions(
        &self,
        protocol: Protocol,
        revision: u64,
    ) -> Result<RoutingRevisions, Error> {
        let controller = self.controller(protocol)?;
        let revisions = controller.revisions.write().await;
        if *controller.stopping.borrow() {
            return Err(Error::Stopping);
        }
        if revisions.get(protocol.config()) != revision {
            return Err(Error::StaleRevision);
        }
        Ok(revisions.clone())
    }

    pub async fn restore_revisions(
        &self,
        protocol: Protocol,
        revisions: RoutingRevisions,
    ) -> Result<(), Error> {
        *self.controller(protocol)?.revisions.write().await = revisions;
        Ok(())
    }

    async fn run(&self, protocol: Protocol, op: Operation) -> Result<Value, Error> {
        let controller = self.controller(protocol)?;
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
        for controller in self.controllers.values() {
            if controller.driver.running().await {
                return true;
            }
        }
        false
    }

    pub async fn shutdown(&self) {
        let stop = |protocol| async move {
            let Some(controller) = self.controllers.get(&protocol) else {
                return;
            };
            let _guard = controller.revisions.write().await;
            match &controller.driver {
                Driver::Settings(..) => (),
                Driver::Bgp(bgp) => bgp.shutdown().await,
                Driver::Bmp(bmp, _) => bmp.shutdown().await,
            }
        };
        tokio::join!(stop(Protocol::Bgp), stop(Protocol::Bmp));
    }
}
