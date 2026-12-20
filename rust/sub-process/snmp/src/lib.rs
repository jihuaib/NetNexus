//! One SNMP runtime owns manager queries, MIB resources and an optional Trap listener.
#[cfg(test)]
mod ci_mib;
mod config;
mod engine;
mod enrich;
mod history;
mod listener;
mod manager;
mod mib;

use config::{Launch, TrapOptions};
use history::History;
use listener::Listeners;
use manager::Query;
use mib::Mib;
use netnexus_snmp_codec::Receiver;
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Arc};
use tokio::{
    sync::{broadcast, watch, Mutex, Semaphore},
    task::{spawn_blocking, JoinSet},
};

const EVENT_CAPACITY: usize = 256;
const MAX_OPERATIONS: u32 = 32;
const NOT_RUNNING: &str = "SNMP 运行时未启动，请先启动 SNMP 服务";

pub const TRAP_EVT: u8 = 1;
pub const RUNTIME_EVT: u8 = 2;
const AGENT_CONNECTION: u8 = 2;
const TRAP_ERROR: u8 = 5;
pub const SERVER_STATUS: u8 = 6;
pub const TRAP_BATCH_RECEIVED: u8 = 7;
pub const HISTORY_CLEARED: u8 = 8;
pub const STATS_UPDATED: u8 = 9;
const MIB_PROGRESS: &str = "mib:compileProgress";
const MIB_CHANGED: &str = "mib:changed";

pub fn validate(config: &Value) -> Result<(), String> {
    Launch::parse(config).map(|_| ())
}

fn trap_event(events: &broadcast::Sender<Value>, sub_type: u8, data: Value) {
    let _ = events.send(json!({"type":TRAP_EVT,"subType":sub_type,"data":data}));
}

fn runtime_event(events: &broadcast::Sender<Value>, data: &Value) {
    let _ = events.send(json!({"type":RUNTIME_EVT,"data":data}));
}

fn stopped() -> Value {
    json!({"running":false,"ready":false,"trapRunning":false,"status":"stopped","totalTraps":0,"historyCount":0})
}

async fn forward_progress(
    mut progress: broadcast::Receiver<Value>,
    events: broadcast::Sender<Value>,
) {
    loop {
        let event = match progress.recv().await {
            Ok(data) => json!({"type":MIB_PROGRESS,"data":data}),
            Err(broadcast::error::RecvError::Lagged(_)) => json!({"type":"resync"}),
            Err(broadcast::error::RecvError::Closed) => break,
        };
        let _ = events.send(event);
    }
}

struct Runtime {
    id: String,
    launch: Arc<Launch>,
    mib: Arc<Mib>,
    progress: JoinSet<()>,
    receiver: Arc<Receiver>,
    options: TrapOptions,
    listener: Option<JoinSet<()>>,
    history: Arc<Mutex<History>>,
    cancel: watch::Sender<()>,
    slots: Arc<Semaphore>,
}

impl Runtime {
    async fn snapshot(&self) -> Value {
        let history = self.history.lock().await;
        json!({
            "runtimeId":self.id,"mibRevision":self.mib.revision(),
            "running":true,"ready":true,"status":"running",
            "trapRunning":self.listener.is_some(),"port":self.options.port,
            "maxTrapHistory":self.options.history_limit,
            "totalTraps":history.total,"historyCount":history.len(),
        })
    }

    fn start_trap(
        &mut self,
        input: &Value,
        loopback: bool,
        events: &broadcast::Sender<Value>,
    ) -> Result<(), String> {
        if self.listener.is_some() {
            return Err("SNMP Trap 服务已经启动".into());
        }
        let options = self.launch.settings.trap.with_overrides(input)?;
        let listeners = Listeners::bind(options.port, loopback)?;
        self.options = options;
        self.history = Arc::new(Mutex::new(History::new(
            events.clone(),
            options.history_limit,
        )));
        trap_event(
            events,
            SERVER_STATUS,
            json!({
                "status":"running","port":options.port,"supportedVersions":self.launch.settings.versions
            }),
        );
        self.listener = Some(listeners.run(&self.receiver, &self.history, events));
        Ok(())
    }

    async fn stop_trap(&mut self, events: &broadcast::Sender<Value>) -> Result<(), String> {
        let Some(mut tasks) = self.listener.take() else {
            return Err("SNMP Trap 服务未启动".into());
        };
        tasks.shutdown().await;
        self.history.lock().await.flush();
        trap_event(events, SERVER_STATUS, json!({"status":"stopped"}));
        Ok(())
    }
}

pub struct Snmp {
    loopback: bool,
    root: PathBuf,
    active: Arc<Mutex<Option<Runtime>>>,
    events: broadcast::Sender<Value>,
}

impl Snmp {
    pub fn new(loopback: bool, root: PathBuf) -> Self {
        Self {
            loopback,
            root,
            active: Arc::default(),
            events: broadcast::channel(EVENT_CAPACITY).0,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    pub async fn snapshot(&self) -> Value {
        match self.active.lock().await.as_ref() {
            Some(runtime) => runtime.snapshot().await,
            None => stopped(),
        }
    }

    pub async fn start(&self, input: Value) -> Result<(), String> {
        let mut active = self.active.lock().await;
        if active.is_some() {
            return Err("SNMP 运行时已经启动".into());
        }
        let root = self.root.clone();
        // Key derivation and restoring the MIB index may block. No Trap socket
        // is bound until a separate startTrap operation is admitted.
        let (launch, receiver, mib) = spawn_blocking(move || {
            let launch = Launch::parse(&input)?;
            let engine = if launch
                .settings
                .versions
                .iter()
                .any(|version| version == "v3")
            {
                Some(engine::load(&root)?)
            } else {
                None
            };
            let receiver = Receiver::new(&input, engine).map_err(|e| e.to_string())?;
            Ok::<_, String>((launch, receiver, Mib::new(root)))
        })
        .await
        .map_err(|_| "SNMP 运行时初始化失败")??;
        let options = launch.settings.trap;
        let id = uuid::Uuid::new_v4().to_string();
        let mut progress = JoinSet::new();
        progress.spawn(forward_progress(mib.subscribe(), self.events.clone()));
        let mut changes = mib.changes();
        let events = self.events.clone();
        let runtime_id = id.clone();
        progress.spawn(async move {
            while changes.changed().await.is_ok() {
                let revision = *changes.borrow_and_update();
                let _ = events.send(json!({"type":MIB_CHANGED,
                    "data":{"runtimeId":runtime_id,"mibRevision":revision}}));
            }
        });
        let runtime = Runtime {
            id,
            launch: Arc::new(launch),
            receiver: Arc::new(receiver),
            mib: Arc::new(mib),
            progress,
            listener: None,
            options,
            history: Arc::new(Mutex::new(History::new(
                self.events.clone(),
                options.history_limit,
            ))),
            cancel: watch::channel(()).0,
            slots: Arc::new(Semaphore::new(MAX_OPERATIONS as usize)),
        };
        runtime_event(&self.events, &runtime.snapshot().await);
        *active = Some(runtime);
        Ok(())
    }

    pub async fn stop(&self) -> Result<(), String> {
        let mut active = self.active.clone().lock_owned().await;
        let Some(mut runtime) = active.take() else {
            return Err(NOT_RUNNING.into());
        };
        let events = self.events.clone();
        // A disconnected management client must not interrupt cleanup or let
        // the next runtime reuse a listener or engine before it is released.
        tokio::spawn(async move {
            runtime.cancel.send_replace(());
            let _ = runtime.stop_trap(&events).await;
            runtime.progress.shutdown().await;
            runtime.mib.stop().await;
            let _drained = runtime
                .slots
                .clone()
                .acquire_many_owned(MAX_OPERATIONS)
                .await;
            drop(runtime);
            runtime_event(&events, &stopped());
            drop(active);
        })
        .await
        .map_err(|_| "停止 SNMP 运行时失败".to_owned())
    }

    async fn trap_control(&self, start: bool, input: Value) -> Result<Value, String> {
        let mut active = self.active.clone().lock_owned().await;
        let events = self.events.clone();
        let loopback = self.loopback;
        tokio::spawn(async move {
            let runtime = active.as_mut().ok_or(NOT_RUNNING)?;
            if start {
                runtime.start_trap(&input, loopback, &events)?;
            } else {
                runtime.stop_trap(&events).await?;
            }
            let state = runtime.snapshot().await;
            runtime_event(&events, &state);
            Ok(state)
        })
        .await
        .map_err(|_| "切换 SNMP Trap 服务失败")?
    }

    pub async fn operation(&self, op: &str, input: Value) -> Result<Value, String> {
        if matches!(op, "startTrap" | "stopTrap") {
            return self.trap_control(op == "startTrap", input).await;
        }
        let active = self.active.lock().await;
        let runtime = active.as_ref().ok_or(NOT_RUNNING)?;
        // Bind operations from an open editor to the launch it displayed.
        // A reconnect can miss both stop and start while the target changes.
        if input.get("runtimeId").is_some_and(|id| id != &runtime.id) {
            return Err("SNMP 进程已重启，请刷新并确认查询目标后重试".into());
        }
        if op == "clearTrapHistory" {
            runtime.history.lock().await.clear();
            return Ok(Value::Null);
        }
        let _slot = runtime
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| "SNMP 请求过多，请稍后重试")?;
        let mut cancel = runtime.cancel.subscribe();
        let mib = runtime.mib.clone();
        let launch = runtime.launch.clone();
        let history = runtime.history.clone();
        drop(active);
        // A slow query, a long walk or a MIB compile must never hold the lifecycle lock.
        tokio::select! {
            biased;
            _ = cancel.changed() => Err("SNMP 服务已停止".into()),
            result = async {
                if let Some(query) = Query::from_name(op) {
                    return query.run(&launch, &mib, self.loopback, &input).await;
                }
                let page = match op {
                    "getTrapList" => history.lock().await.page(&input, &launch.community)?,
                    "getTrapDetail" => {
                        let id = input["id"].as_str().ok_or("缺少 Trap ID")?;
                        history.lock().await.detail(id)?
                    }
                    _ => return mib.operation(op, input).await,
                };
                spawn_blocking(move || page.read(&mib)).await.map_err(|_| "读取 Trap 数据失败")?
            } => result,
        }
    }
}
