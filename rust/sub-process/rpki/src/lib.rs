//! One cache per running service. A stopped host can still edit its Router Keys.
#[cfg(test)]
mod ci_store;
mod config;
mod network;
mod operation;
mod rtr;
mod store;

pub use config::normalize;
pub use operation::Operation;

use netnexus_contracts::process::EVENT_CAPACITY;
use rtr::Cache;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use store::Store;
use tokio::sync::{broadcast, Mutex, Semaphore};
use tokio_util::sync::CancellationToken;

pub const STOPPED: &str = "RPKI未运行，请先启动RPKI服务";
pub const EVENT: &str = "rpki:event";
pub const RECORD_REQUEST_BYTES: usize = 64 * 1024 * 1024;
const MAX_QUERY_READERS: u32 = 4;
type Events = broadcast::Sender<Value>;

fn database(directory: &Path) -> PathBuf {
    directory.join("rpki.sqlite")
}

pub async fn offline_keys(directory: &Path, op: Operation, input: Value) -> Result<Value, String> {
    if !op.is_router_key() {
        return Err(STOPPED.into());
    }
    let path = database(directory);
    tokio::task::spawn_blocking(move || {
        Store::open(&path)?
            .execute(op, &input)
            .map(|result| result.data)
    })
    .await
    .map_err(|e| e.to_string())?
}

struct Running {
    cache: Arc<Cache>,
    store: Store,
    readers: Arc<Semaphore>,
    writer: Arc<Semaphore>,
    cancel: CancellationToken,
    listener: network::Listener,
}

pub struct Server {
    db: PathBuf,
    loopback: bool,
    events: Events,
    active: Mutex<Option<Running>>,
    failure: Arc<std::sync::Mutex<Option<Value>>>,
}

impl Server {
    pub fn new(directory: &Path, loopback: bool) -> Self {
        Self {
            db: database(directory),
            loopback,
            events: broadcast::channel(EVENT_CAPACITY).0,
            active: Mutex::new(None),
            failure: Arc::default(),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    pub async fn snapshot(&self) -> Value {
        let active = self.active.lock().await;
        let failure = self.failure.lock().unwrap();
        failure
            .clone()
            .unwrap_or_else(|| json!({"running":active.is_some()}))
    }

    pub async fn start(&self, mut input: Value) -> Result<(), String> {
        let mut active = self.active.lock().await;
        if active.is_some() {
            return Err("RPKI 已启动".into());
        }
        let config = normalize(&input["config"]).map_err(|e| e.to_string())?;
        let auth = input["auth"].take();
        if config["authType"] != auth["authType"] {
            return Err("RPKI 认证方式不匹配".into());
        }
        let db = self.db.clone();
        let legacy = config["maxProtocolVersion"] == rtr::V2 && config["aspaFormat"] == "legacy";
        let (store, serial) = tokio::task::spawn_blocking(move || {
            let mut store = Store::open(&db)?;
            if legacy {
                store.require_legacy()?;
            }
            let serial = store.serial()?;
            Ok::<_, String>((store, serial))
        })
        .await
        .map_err(|e| e.to_string())??;
        let tx = self.events.clone();
        let cache = Cache::new(
            store.clone(),
            serial,
            &config,
            Arc::new(move |data| {
                let _ = tx.send(json!({"type":"clients","data":data}));
            }),
        );
        let cancel = CancellationToken::new();
        let port = config["port"].as_str().unwrap().parse().unwrap();
        let sockets =
            network::Sockets::bind(port, self.loopback, auth).map_err(|e| e.to_string())?;
        let failure = self.failure.clone();
        *failure.lock().unwrap() = None;
        let tx = self.events.clone();
        let _ = tx.send(json!({"type":"runtime","data":{"running":true}}));
        let on_failure = store.clone();
        let listener = sockets.listen(cache.clone(), cancel.clone(), move |data| {
            on_failure.cancel();
            *failure.lock().unwrap() = Some(data.clone());
            let _ = tx.send(json!({"type":"runtime","data":data}));
        });
        *active = Some(Running {
            cache,
            store,
            readers: Arc::new(Semaphore::new(MAX_QUERY_READERS as usize)),
            writer: Arc::new(Semaphore::new(1)),
            cancel,
            listener,
        });
        tracing::info!(port, serial, "RPKI-RTR 已启动");
        Ok(())
    }

    pub async fn stop(&self) {
        let mut active = self.active.lock().await;
        if let Some(run) = active.take() {
            run.cancel.cancel();
            run.store.cancel();
            run.listener.wait().await;
            let _writer = run.writer.acquire().await;
            let _readers = run.readers.acquire_many(MAX_QUERY_READERS).await;
            run.cache.wait_snapshots().await;
            if self.failure.lock().unwrap().is_none() {
                let _ = self
                    .events
                    .send(json!({"type":"runtime","data":{"running":false}}));
            }
            tracing::info!("RPKI-RTR 已停止");
        }
    }

    pub async fn perform(&self, op: Operation, input: Value) -> Result<Value, String> {
        let active = self.active.lock().await;
        let run = active
            .as_ref()
            .filter(|s| !s.cancel.is_cancelled())
            .ok_or(STOPPED)?;
        if op == Operation::Clients {
            return Ok(Value::Array(run.cache.clients()));
        }
        if op == Operation::Reload {
            return run.listener.reload(input).await;
        }
        let (store, cache, tx) = (run.store.clone(), run.cache.clone(), self.events.clone());
        // Each query has its own SQLite connection and page cache. Readers
        // share a separate budget so imports cannot starve interactive reads.
        let slots = if op.is_query() {
            run.readers.clone()
        } else {
            run.writer.clone()
        };
        let cancel = run.cancel.clone();
        drop(active);
        // Cancellation of the HTTP stream must never split the transaction and
        // serial publication. The blocking task owns the guard through both.
        let guard = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(STOPPED.into()),
            permit = slots.acquire_owned() => permit.map_err(|_| STOPPED)?,
        };
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let mut result = store.execute(op, &input)?;
            if result.changed {
                let invalidated = cache.publish(result.serial, result.delta);
                if result.data.is_object() {
                    result.data["cacheSerial"] = result.serial.into();
                    result.data["invalidated"] = invalidated.into();
                }
                let _ = tx.send(json!({"type":op.topic(),"data":{"cacheSerial":result.serial}}));
            }
            Ok(result.data)
        })
        .await
        .map_err(|e| e.to_string())?
    }
}
