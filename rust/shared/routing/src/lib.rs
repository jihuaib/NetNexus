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

pub use netnexus_bgp::MrtImport;
pub use netnexus_bmp::BmpQuery;
pub use netnexus_contracts::Error;
pub use profiles::{ao_change, rpki_credentials};

// Revision and worker generation must fit exactly in a JavaScript number.
const REVISION_BITS: u32 = u32::BITS;
const GENERATION_BITS: u32 = f64::MANTISSA_DIGITS - REVISION_BITS;
const MAX_CONCURRENT_READERS: u32 = 4;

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
    fn bgp(&self) -> Result<&Bgp, Error> {
        match self {
            Self::Bgp(bgp) => Ok(bgp),
            _ => Err(Error::Invalid("请先启动 BGP 服务".into())),
        }
    }

    async fn call(&self, method: &str, args: Vec<Value>) -> Result<Value, Error> {
        let result = self.dispatch(method, args).await;
        match &result {
            Ok(data)
                if method.starts_with("get") && tracing::event_enabled!(tracing::Level::INFO) =>
            {
                // Only the operation and numeric result metadata are safe to log.
                // The returned rows can contain untrusted packet data or settings.
                let rows = data.as_array().or_else(|| data["list"].as_array());
                if let Some(rows) = rows {
                    tracing::info!(
                        method,
                        count = rows.len(),
                        total = data["total"].as_u64(),
                        page = data["page"].as_u64(),
                        page_size = data["pageSize"].as_u64(),
                        "路由协议查询完成"
                    );
                } else {
                    tracing::debug!(method, "路由协议查询完成");
                }
            }
            Err(_) if matches!(self, Self::Settings(..)) || method.ends_with("Settings") => {
                tracing::error!(method, "路由协议配置或离线操作失败");
            }
            _ => {}
        }
        result
    }

    async fn dispatch(&self, method: &str, args: Vec<Value>) -> Result<Value, Error> {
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
                            .inspect_err(|_| tracing::error!(method, "读取 BMP TCP 认证配置失败"))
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
        anyhow::ensure!(
            generation < (1 << GENERATION_BITS),
            "路由服务重启次数超出范围"
        );
        Ok(Self {
            initial: generation << REVISION_BITS,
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
    ImportMrt(MrtImport, std::fs::File),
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
            Operation::ImportMrt(job, file) => self
                .driver
                .bgp()?
                .import_mrt(job, file)
                .await
                .map_err(|e| Error::Invalid(e.to_string())),
            Operation::Config { name, update } => {
                let revision = revisions.get(&name);
                if let Some((expected, config)) = update {
                    if revision != expected {
                        tracing::warn!(document = %name, revision, expected, "路由协议配置版本冲突");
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
                    tracing::info!(document = %name, revision = next, "路由协议配置已保存");
                    revisions.documents.insert(name, next);
                    Ok(json!({"revision":next}))
                } else {
                    let config = self.driver.call(&format!("load{name}"), vec![]).await?;
                    tracing::debug!(document = %name, revision, "路由协议配置已读取");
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
    bmp_failure: std::sync::Mutex<Option<Value>>,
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
            bmp_failure: Default::default(),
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
                    revisions: RwLock::with_max_readers(
                        RoutingRevisions::new(generation)?,
                        MAX_CONCURRENT_READERS,
                    ),
                    stopping: stopping.clone(),
                }),
            );
        }
        Ok(Self {
            controllers,
            bmp_failure: Default::default(),
        })
    }

    /// Retain a terminal listener error across the handoff to offline settings.
    pub fn observe_bmp_runtime(&self, data: &Value) {
        let mut failure = self.bmp_failure.lock().unwrap();
        if data["running"] == true {
            failure.take();
        } else if data["unexpected"] == true {
            *failure = Some(data.clone());
        }
    }

    pub fn bmp_stopped_with_error(&self) -> bool {
        self.bmp_failure.lock().unwrap().is_some()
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
            tracing::warn!(
                document = protocol.config(),
                expected = revision,
                revision = revisions.get(protocol.config()),
                "协议启停配置版本冲突"
            );
            return Err(Error::StaleRevision);
        }
        Ok(revisions.clone())
    }

    pub async fn restore_revisions(
        &self,
        protocol: Protocol,
        revisions: RoutingRevisions,
    ) -> Result<(), Error> {
        let controller = self.controller(protocol)?;
        let mut current = controller.revisions.write().await;
        let mut revisions = revisions;
        // Profile edits stay on the host while the collector is running.
        // Its older copy cannot roll the editor revision back on clean stop.
        if protocol == Protocol::Bmp
            && matches!(controller.driver, Driver::Settings(..))
            && revisions.initial == current.initial
        {
            for name in ["TcpAoSettings", "TcpMd5Settings"] {
                if let Some(&latest) = current.documents.get(name) {
                    revisions.documents.insert(name.to_owned(), latest);
                }
            }
        }
        *current = revisions;
        Ok(())
    }

    pub async fn prepare_mrt(&self, family: u8, limit: Option<u32>) -> Result<MrtImport, Error> {
        let controller = self.controller(Protocol::Bgp)?;
        if *controller.stopping.borrow() {
            return Err(Error::Stopping);
        }
        controller
            .driver
            .bgp()?
            .prepare_mrt(family, limit)
            .await
            .map_err(|e| Error::Invalid(e.to_string()))
    }

    pub async fn import_mrt(&self, job: MrtImport, file: std::fs::File) -> Result<Value, Error> {
        self.run(Protocol::Bgp, Operation::ImportMrt(job, file))
            .await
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
        let mut result = self
            .run(protocol, Operation::Request(method.to_owned(), args))
            .await?;
        if protocol == Protocol::Bmp && method == "getRuntimeState" && result["running"] == false {
            if let Some(error) = self.bmp_failure.lock().unwrap().as_ref() {
                for key in ["unexpected", "code", "reason"] {
                    result[key] = error[key].clone();
                }
            }
        }
        Ok(result)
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
