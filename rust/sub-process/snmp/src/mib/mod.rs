//! Per-instance MIB workspace. Compilation and SQLite access run outside
//! protocol I/O. Readers see either the last good index or its replacement.
mod compile;
mod index;
mod parser;
mod progress;
mod storage;

use index::Index;
use progress::Progress;
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, RwLock,
    },
};
use tokio::sync::{broadcast, watch, Mutex};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const EVENT_CAPACITY: usize = 256;

pub struct Mib {
    path: PathBuf,
    index: RwLock<Arc<Index>>,
    serial: Mutex<()>,
    events: broadcast::Sender<Value>,
    revision: watch::Sender<u64>,
    stopping: AtomicBool,
}

impl Mib {
    pub fn new(root: PathBuf) -> Self {
        let service = Self {
            path: root.join("snmp-mib"),
            index: RwLock::new(Arc::new(Index::initial())),
            serial: Mutex::new(()),
            events: broadcast::channel(EVENT_CAPACITY).0,
            revision: watch::channel(0).0,
            stopping: AtomicBool::new(false),
        };
        if let Ok(db) = storage::open(&service.path) {
            if let Ok(index) = service.restore(&db) {
                *service.index.write().unwrap() = Arc::new(index);
            }
        }
        service
    }

    fn restore(&self, db: &rusqlite::Connection) -> Result<Index> {
        if let Ok(Some(index)) = storage::restore(db) {
            return Ok(index);
        }
        let paths = storage::requested(db)?;
        if paths.is_empty() {
            return Ok(Index::initial());
        }
        let mut progress = Progress::new(&self.events, &Value::Null);
        let index = compile::build(db, paths, &mut progress, self)?;
        storage::save(db, &index)?;
        Ok(index)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.revision.subscribe()
    }
    pub fn revision(&self) -> u64 {
        *self.revision.borrow()
    }
    pub async fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        let _guard = self.serial.lock().await;
    }
    fn check(&self) -> Result<()> {
        if self.stopping.load(Ordering::Acquire) {
            return Err("SNMP 运行时已停止".into());
        }
        Ok(())
    }
    fn current(&self) -> Arc<Index> {
        self.index.read().unwrap().clone()
    }
    pub fn summary(&self) -> Value {
        let (index, revision) = {
            let current = self.index.read().unwrap();
            (current.clone(), self.revision())
        };
        let mut result = index.summary();
        result["mibRevision"] = revision.into();
        result
    }
    pub fn translate_oid(&self, oid: &str) -> Value {
        self.current().translate(oid)
    }
    pub fn enrich_varbind(&self, varbind: &mut Value) {
        self.current().enrich(varbind)
    }

    pub async fn operation(
        self: &Arc<Self>,
        op: &str,
        data: Value,
    ) -> std::result::Result<Value, String> {
        let service = self.clone();
        let op = op.to_owned();
        tokio::task::spawn_blocking(move || {
            service.perform(&op, data).map_err(|err| err.to_string())
        })
        .await
        .map_err(|_| "MIB 后台任务异常".to_owned())?
    }

    fn perform(&self, op: &str, mut data: Value) -> Result<Value> {
        self.check()?;
        match op {
            "getMibStatus" => return Ok(self.summary()),
            "getMibTreeChildren" => {
                return Ok(self
                    .current()
                    .children(data["parentOid"].as_str().unwrap_or_default()))
            }
            "translateOid" => {
                return Ok(self.translate_oid(data["oid"].as_str().ok_or("缺少 OID")?))
            }
            _ => {}
        }
        let _guard = self.serial.blocking_lock();
        self.check()?;
        let mut db = storage::open(&self.path)?;
        let tx = db.transaction()?;
        let mut replacement = None;
        let mut progress = Progress::new(&self.events, &data);
        let mut result = match op {
            "getMibSource" => storage::source(&tx, &data)?,
            "uploadMibs" => storage::upload(&tx, data)?,
            "compileMibs" => {
                progress.phase("preparing", "正在准备 MIB 编译");
                let result = (|| -> Result<Value> {
                    let (paths, changed) = storage::apply(&tx, &mut data)?;
                    if !changed
                        && data["force"] != true
                        && self.current().report.requested_files == paths
                    {
                        let mut value = self.summary();
                        value["cacheHit"] = json!(true);
                        return Ok(value);
                    }
                    let index = compile::build(&tx, paths, &mut progress, self)?;
                    progress.phase("caching", "正在保存 MIB 缓存");
                    storage::save(&tx, &index)?;
                    let value = index.summary();
                    replacement = Some(index);
                    Ok(value)
                })();
                if let Err(err) = &result {
                    progress.phase("failed", &err.to_string());
                }
                result?
            }
            "clearMibs" => {
                storage::clear(&tx)?;
                let index = Index::initial();
                let value = index.summary();
                replacement = Some(index);
                value
            }
            "saveMibProject" => storage::save_project(&tx, &data, &self.current())?,
            "listMibProjects" => storage::projects(&tx)?,
            "importMibProject" => {
                let project = storage::import(&tx, &data)?;
                let index = self.restore(&tx)?;
                let value = json!({"project":project,"summary":index.summary(),"requestedFiles":index.report.requested_files});
                replacement = Some(index);
                value
            }
            _ => return Err("不支持的 MIB 操作".into()),
        };
        self.check()?;
        tx.commit()?;
        if let Some(index) = replacement {
            // Publish only committed changes, including imports and clears.
            let mut current = self.index.write().unwrap();
            *current = Arc::new(index);
            self.revision.send_modify(|revision| *revision += 1);
        }
        if result.get("summary").is_some() {
            result["summary"]["mibRevision"] = self.revision().into();
        } else if matches!(op, "compileMibs" | "clearMibs") {
            result["mibRevision"] = self.revision().into();
        }
        if op == "compileMibs" {
            progress.complete(&result);
        }
        Ok(result)
    }
}
