use crate::{
    analysis,
    catalog::{Catalog, SourceFile},
    external,
    ingest::Batch,
    routes, topology, BmpQuery, BmpSettings, Emit,
};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Params};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        Arc, Mutex,
    },
};

pub(crate) fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub(crate) fn id(s: &str) -> String {
    topology::hex(&Sha256::digest(s.as_bytes()))
}

#[derive(Default)]
struct Counters {
    invalid_frames: u64,
    dropped_updates: u64,
    write_failures: u64,
    diagnostics: std::collections::VecDeque<Value>,
}

#[derive(Clone)]
pub(crate) struct Database {
    pub settings: BmpSettings,
    pub catalog: Arc<Catalog>,
    counters: Arc<Mutex<Counters>>,
    assurance: Arc<AtomicBool>,
    initialized: Arc<AtomicBool>,
}

pub(crate) const MAX_RECENT_DIAGNOSTICS: usize = 32;

impl Database {
    pub fn new(root: &Path) -> Result<Self> {
        let settings = BmpSettings::new(root)?;
        let catalog = Catalog::discover(&settings.directory)?;
        let count = catalog.count()?;
        tracing::info!(
            directory = crate::files::CLIENTS,
            sources = count,
            journal = "wal",
            "BMP 持久化目录已就绪"
        );
        Ok(Self {
            settings,
            initialized: Arc::new(AtomicBool::new(count > 0)),
            assurance: Arc::default(),
            catalog: Arc::new(catalog),
            counters: Arc::default(),
        })
    }
    pub fn start(&self) {
        *self.counters.lock().unwrap_or_else(|e| e.into_inner()) = Counters::default();
        self.initialized.store(true, Relaxed);
    }
    pub fn delete(&self) -> Result<Value> {
        let result = self.catalog.remove(None)?;
        self.assurance.store(false, Relaxed);
        self.initialized.store(false, Relaxed);
        *self.counters.lock().unwrap_or_else(|e| e.into_inner()) = Counters::default();
        Ok(result)
    }
    pub fn record(&self, batch: &mut Batch) {
        if batch.invalid_frames == 0 && batch.dropped_updates == 0 && batch.diagnostics.is_empty() {
            return;
        }
        let mut stats = self.counters.lock().unwrap_or_else(|e| e.into_inner());
        stats.invalid_frames += batch.invalid_frames;
        stats.dropped_updates += batch.dropped_updates;
        stats.diagnostics.append(&mut batch.diagnostics);
        let excess = stats
            .diagnostics
            .len()
            .saturating_sub(MAX_RECENT_DIAGNOSTICS);
        stats.diagnostics.drain(..excess);
    }

    pub fn failure(&self, write: bool) {
        let mut stats = self.counters.lock().unwrap_or_else(|e| e.into_inner());
        if write {
            stats.write_failures += 1;
        } else {
            stats.invalid_frames += 1;
        }
    }

    pub fn status(&self, running: bool, threads: Option<Value>) -> Result<Value> {
        let count = self.catalog.count()?;
        let stats = self.counters.lock().unwrap_or_else(|e| e.into_inner());
        let ready = self.initialized.load(Relaxed);
        let mut status = json!({"ready":ready && stats.write_failures==0,"enabled":true,"running":running,
            "recentDiagnostics":stats.diagnostics,"invalidFrames":stats.invalid_frames,
            "droppedUpdates":stats.dropped_updates,"writeFailures":stats.write_failures,
            "journalMode":ready.then_some("wal"),"clientDatabaseCount":count,
            "writerWorkerCount":0,"ingestWorkerCount":0,"activeClientCount":0,"clientThreads":[],
            "ingestThreadIds":[],"writerThreadIds":[],"acceptingClients":false});
        if let Some(Value::Object(fields)) = threads {
            status.as_object_mut().unwrap().extend(fields);
            let healthy = status["clientLimit"] == status["writerWorkerCount"]
                && status["clientLimit"] == status["ingestWorkerCount"];
            status["ready"] = json!(ready && healthy && stats.write_failures == 0);
            status["watermark"]["failed"] = json!(!healthy || stats.write_failures > 0);
        }
        Ok(status)
    }

    pub fn external(&self, kind: BmpQuery, input: &Value, threads: Option<Value>) -> Result<Value> {
        let running = threads.is_some();
        if matches!(kind, BmpQuery::PersistenceStatus) {
            let mut status = self.status(running, threads)?;
            status.as_object_mut().unwrap().retain(|key, _| {
                !matches!(
                    key.as_str(),
                    "recentDiagnostics" | "clientThreads" | "ingestThreadIds" | "writerThreadIds"
                )
            });
            return self.catalog.snapshots(None, |dbs| {
                let (mut sources, mut scopes, mut routes) = (0u64, 0u64, 0u64);
                for file in dbs {
                    let db = file.snapshot()?;
                    let (source_count, scope_count, route_count): (u64, u64, u64) = db.query_row(
                        "SELECT (SELECT count(*) FROM clients),count(*),
                         coalesce(sum(active+stale),0) FROM scopes",
                        [],
                        |r| r.try_into(),
                    )?;
                    sources += source_count;
                    scopes += scope_count;
                    routes += route_count;
                }
                status["countsExact"] = true.into();
                status["sources"] = sources.into();
                status["scopes"] = scopes.into();
                status["currentRoutes"] = routes.into();
                Ok(status)
            });
        }
        ensure!(
            running || matches!(kind, BmpQuery::PersistedRoutes),
            "BMP未启动"
        );
        let source = if matches!(kind, BmpQuery::PersistedRoutes) {
            input["sourceId"].as_str().filter(|s| !s.is_empty())
        } else {
            None
        };
        self.catalog
            .snapshots(source, |dbs| external::query(dbs, kind, input))
    }

    pub fn query(&self, method: &str, args: &[Value], running: bool, emit: &Emit) -> Result<Value> {
        let first = args.first().unwrap_or(&Value::Null);
        match method {
            "getRuntimeState" => {
                return Ok(json!({"running":running,"config":self.settings.get()}))
            }
            "loadBmpConfig" => return Ok(self.settings.get()),
            "getPersistenceDatabaseInfo" => return self.catalog.info(running),
            "setRouteAssuranceEnabled" => {
                let flag = first.as_bool().context("无效的路由保障状态")?;
                self.assurance.store(flag, Relaxed);
                tracing::info!(enabled = flag, "BMP 路由保障状态已更新");
                return Ok(json!({"enabled":flag}));
            }
            "getClientList" => {
                return self.catalog.snapshots(None, |dbs| {
                    let mut rows = Vec::new();
                    for file in dbs {
                        if let Value::Array(mut group) = clients(&file.snapshot()?)? {
                            rows.append(&mut group);
                        }
                    }
                    rows.sort_by_key(|v| v["isOnline"] != true);
                    Ok(Value::Array(rows))
                })
            }
            "getPersistedRoutes" => {
                return self.catalog.snapshots(
                    first["sourceId"].as_str().filter(|s| !s.is_empty()),
                    |dbs| routes::page_many(dbs, first),
                )
            }
            "getRouteLens" => {
                let state = match args {
                    [_, state, ..] => Some(state),
                    _ => None,
                };
                return self
                    .catalog
                    .snapshots(None, |dbs| analysis::lens(dbs, first, state));
            }
            "getRouteAssurance" => {
                return self.catalog.snapshots(None, |dbs| {
                    analysis::assurance(dbs, first, self.assurance.load(Relaxed))
                })
            }
            _ => {}
        }
        self.catalog.snapshots(selector_source(first), |dbs| {
            let found = resolve(dbs, first)?;
            if method == "getClient" {
                return Ok(found.map(|(_, c)| c).unwrap_or(Value::Null));
            }
            let (db, client) = found.context("找不到 BMP 客户端")?;
            let db = &db;
            match method {
                "getBgpSessions" | "getBgpInstances" => {
                    topology::owners(db, &client, method == "getBgpInstances")
                }
                "getBgpStatisticsReports" | "getBgpInstanceStatisticsReports" => {
                    statistics(db, &client, method == "getBgpInstanceStatisticsReports")
                }
                "getBgpRoutes"
                | "getBgpInstanceRoutes"
                | "getBgpRouteDetail"
                | "getBgpInstanceRouteDetail" => routes::request(db, &client, method, args, emit),
                _ => bail!("未知 BMP 方法"),
            }
        })
    }

    pub fn mutation_source(&self, selector: &Value) -> Result<String> {
        if let Some(src) = selector_source(selector) {
            return Ok(src.to_owned());
        }
        self.catalog.snapshots(None, |dbs| {
            let (_, client) = resolve(dbs, selector)?.context("找不到 BMP 客户端")?;
            Ok(client["sourceId"]
                .as_str()
                .context("缺少客户源标识")?
                .to_owned())
        })
    }

    // While running these operations must go through the same writer as
    // the source's monitor frames, reconnect, EOR and close.
    pub fn mutate(
        &self,
        live: Option<&Connection>,
        source: &str,
        method: &str,
        args: &[Value],
        emit: &Emit,
    ) -> Result<Value> {
        let first = args.first().context("缺少客户源标识")?;
        if method == "deleteClientData" {
            ensure!(
                live.is_none() && first["sourceId"] == source,
                "客户端在线或标识不匹配"
            );
            let remote = first["remoteIp"].as_str().context("缺少远端地址")?;
            let result = self.catalog.remove(Some((source, remote)))?;
            self.counters
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .diagnostics
                .retain(|d| d["sourceId"] != source);
            invalidate(emit);
            return Ok(result);
        }
        let offline;
        let db = if let Some(db) = live {
            db
        } else {
            offline = self.catalog.open(source, false)?;
            &offline
        };
        let client = client(db, first)?.context("找不到 BMP 客户端")?;
        routes::request(db, &client, method, args, emit)
    }
}

fn selector_source(selector: &Value) -> Option<&str> {
    let key = selector
        .as_str()
        .or_else(|| selector["clientKey"].as_str())
        .unwrap_or("");
    if key.starts_with("connection:") {
        return None;
    }
    key.strip_prefix("source:")
        .or_else(|| selector["persistentSourceId"].as_str())
        .or_else(|| selector["sourceId"].as_str())
}

fn resolve(dbs: &[SourceFile], selector: &Value) -> Result<Option<(Connection, Value)>> {
    let mut offline = None;
    for file in dbs {
        let db = file.snapshot()?;
        if let Some(c) = client(&db, selector)? {
            if c["isOnline"] == true {
                return Ok(Some((db, c)));
            }
            offline = Some((db, c));
        }
    }
    Ok(offline)
}

pub(crate) fn invalidate(emit: &Emit) {
    for event in ["bmp:routeLensInvalidated", "bmp:routeAssuranceInvalidated"] {
        emit(event, json!({"reason":"bmp-data-change"}));
    }
}

fn list(db: &Connection, sql: &str, params: impl Params) -> Result<Value> {
    let mut st = db.prepare(sql)?;
    let rows = st.query_map(params, |row| row.get::<_, String>(0))?;
    let mut data = Vec::new();
    for row in rows {
        data.push(serde_json::from_str(&row?)?);
    }
    Ok(Value::Array(data))
}

pub(crate) fn clients(db: &Connection) -> Result<Value> {
    list(
        db,
        "SELECT data FROM clients ORDER BY online DESC,rowid",
        [],
    )
}

pub(crate) fn statistics(db: &Connection, client: &Value, instance: bool) -> Result<Value> {
    let src = client["sourceId"].as_str().context("缺少客户源标识")?;
    let mut reports = list(
        db,
        "SELECT data FROM statistics WHERE src=? AND (rib=0)=?",
        params![src, instance],
    )?;
    for report in reports.as_array_mut().unwrap() {
        let owner = if instance { "instance" } else { "session" };
        let current = client["isOnline"] == true
            && report["client"]["connectionId"].is_string()
            && report["client"]["connectionId"] == client["connectionId"];
        report[owner]["isOnline"] = json!(current);
        report["client"] = client.clone();
    }
    Ok(reports)
}

pub(crate) fn client(db: &Connection, selector: &Value) -> Result<Option<Value>> {
    let key = selector
        .as_str()
        .or_else(|| selector["clientKey"].as_str())
        .unwrap_or("");
    let data = if key.starts_with("connection:") {
        db.query_row(
            "SELECT data FROM clients WHERE connection=? ORDER BY online DESC,rowid DESC LIMIT 1",
            [key],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    } else {
        let src = key
            .strip_prefix("source:")
            .or_else(|| selector["persistentSourceId"].as_str())
            .or_else(|| selector["sourceId"].as_str())
            .context("无效的 BMP 客户端标识")?;
        db.query_row("SELECT data FROM clients WHERE src=?", [src], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
    };
    data.map(|s| serde_json::from_str(&s).map_err(Into::into))
        .transpose()
}
