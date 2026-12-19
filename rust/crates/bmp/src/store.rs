use crate::{analysis, normalize, routes, topology, Emit};
use anyhow::{anyhow, bail, ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Params};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub(crate) fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub(crate) fn id(s: &str) -> String {
    topology::hex(&Sha256::digest(s.as_bytes()))
}

#[derive(Clone)]
pub(crate) struct Database(Arc<Mutex<Store>>);

pub(crate) struct Store {
    path: PathBuf,
    pub config: Value,
    db: Option<Connection>,
    assurance: bool,
    pub invalid_frames: u64,
    pub dropped_updates: u64,
    pub write_failures: u64,
    pub diagnostics: std::collections::VecDeque<Value>,
}

impl Database {
    pub fn new(root: &Path) -> Result<Self> {
        let path = root.join("bmp");
        fs::create_dir_all(&path)?;
        let config_path = path.join("config.json");
        let config = if config_path.try_exists()? {
            normalize(&serde_json::from_slice(&fs::read(config_path)?)?)?
        } else {
            normalize(&json!({}))?
        };
        let mut store = Store {
            path,
            config,
            db: None,
            assurance: false,
            invalid_frames: 0,
            dropped_updates: 0,
            write_failures: 0,
            diagnostics: Default::default(),
        };
        if store.file().try_exists()? {
            store.open()?
        }
        Ok(Self(Arc::new(Mutex::new(store))))
    }

    /// Run potentially long analysis against a separate WAL read snapshot.
    /// Ingestion continues while the caller walks the full table.
    pub async fn analyze(&self, lens: bool, args: Vec<Value>) -> Result<Value> {
        let (file, enabled) = self
            .with(|s| {
                s.conn()?;
                Ok((s.file(), s.assurance))
            })
            .await?;
        tokio::task::spawn_blocking(move || {
            let reader =
                Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let input = args.first().unwrap_or(&Value::Null);
            if lens {
                analysis::lens(&reader, input, args.get(1))
            } else {
                analysis::assurance(&reader, input, enabled)
            }
        })
        .await?
    }

    pub async fn with<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Store) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let store = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut db = store.lock().map_err(|_| anyhow!("BMP 数据库不可用"))?;
            f(&mut db)
        })
        .await?
    }
}

impl Store {
    fn file(&self) -> PathBuf {
        self.path.join("routes.sqlite3")
    }

    pub fn conn(&self) -> Result<&Connection> {
        self.db.as_ref().context("BMP 持久化未启动")
    }

    pub fn open(&mut self) -> Result<()> {
        self.invalid_frames = 0;
        self.dropped_updates = 0;
        self.write_failures = 0;
        self.diagnostics.clear();
        if self.db.is_none() {
            let mut db = Connection::open(self.file())?;
            db.execute_batch(include_str!("schema.sql"))?;
            let tx = db.transaction()?;
            // Any live flag at process startup belongs to an interrupted connection.
            tx.execute("UPDATE epochs SET started=NULL,state='down',reason='collector-restart'
                        WHERE scope IN (SELECT id FROM scopes JOIN clients USING(src) WHERE online=1)",[])?;
            tx.execute(
                "UPDATE routes SET staleAt=?1,reason='collector-restart' WHERE staleAt IS NULL AND scope IN
                (SELECT id FROM scopes JOIN clients USING(src) WHERE online=1)",
                [now()],
            )?;
            tx.execute(
                "UPDATE owners SET data=json_set(data,'$.isOnline',json('false'))
                WHERE src IN (SELECT src FROM clients WHERE online=1)",
                [],
            )?;
            tx.execute("UPDATE clients SET online=0,data=json_set(data,'$.isOnline',json('false'),'$.connectionState','closed') WHERE online=1",[])?;
            tx.commit()?;
            self.db = Some(db);
        }
        Ok(())
    }

    pub fn save(&mut self, config: Value) -> Result<Value> {
        let tmp = self.path.join("config.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&config)?)?;
        fs::rename(&tmp, self.path.join("config.json"))?;
        self.config = config;
        Ok(self.config.clone())
    }

    fn files(&self) -> [PathBuf; 3] {
        ["routes.sqlite3", "routes.sqlite3-wal", "routes.sqlite3-shm"]
            .map(|name| self.path.join(name))
    }

    pub fn delete(&mut self) -> Result<Value> {
        if let Some(db) = self.db.take() {
            db.close().map_err(|(_, e)| e)?;
        }
        let mut count = 0;
        for f in self.files() {
            if f.try_exists()? {
                fs::remove_file(f)?;
                count += 1;
            }
        }
        self.assurance = false;
        self.diagnostics.clear();
        Ok(json!({"deleted":count}))
    }

    fn info(&self, running: bool) -> Result<Value> {
        let mut size = 0;
        let mut count = 0;
        for f in self.files() {
            if f.try_exists()? {
                size += f.metadata()?.len();
                count += 1;
            }
        }
        Ok(
            json!({"running":running,"busy":running,"starting":false,"deleting":false,
            "exists":count>0,"fileCount":count,"totalSize":size,"storageDirectory":self.path,"dbPath":self.file(),
            "clientDatabaseCount":0}),
        )
    }

    pub fn query(
        &mut self,
        method: &str,
        args: &[Value],
        running: bool,
        emit: &Emit,
    ) -> Result<Value> {
        let first = args.first().unwrap_or(&Value::Null);
        match method {
            "getRuntimeState" => return Ok(json!({"running":running,"config":self.config})),
            "loadBmpConfig" => return Ok(self.config.clone()),
            "getPersistenceStatus" => {
                return Ok(
                    json!({"ready":self.db.is_some() && self.write_failures==0,"enabled":true,"running":running,
                "recentDiagnostics":self.diagnostics, "invalidFrames":self.invalid_frames,"droppedUpdates":self.dropped_updates,"writeFailures":self.write_failures,
                "journalMode":if self.db.is_some(){Some("wal")}else{None},"writerWorkerCount":1}),
                )
            }
            "getPersistenceDatabaseInfo" => return self.info(running),
            "getClientList" if self.db.is_none() => return Ok(json!([])),
            "getClient" if self.db.is_none() => return Ok(Value::Null),
            "setRouteAssuranceEnabled" => {
                self.assurance = first.as_bool().context("无效的路由保障状态")?;
                return Ok(json!({"enabled":self.assurance}));
            }
            _ => {}
        }
        let db = self.conn()?;
        match method {
            "getClientList" => list(
                db,
                "SELECT data FROM clients ORDER BY online DESC,rowid",
                [],
            ),
            "getClient" => Ok(client(db, first)?.unwrap_or(Value::Null)),
            "deleteClientData" => {
                let src = first["sourceId"].as_str().context("缺少客户源标识")?;
                let deleted=db.execute("DELETE FROM clients WHERE src=?1 AND online=0 AND json_extract(data,'$.remoteIp')=?2",params![src, first["remoteIp"].as_str()])?;
                ensure!(deleted == 1, "客户端在线或标识不匹配");
                self.diagnostics.retain(|d| d["sourceId"] != src);
                invalidate(emit);
                Ok(json!({"deleted":deleted,"sourceId":src}))
            }
            "getPersistedRoutes" => routes::page(db, first),
            _ => {
                let client = client(db, first)?.context("找不到 BMP 客户端")?;
                let src = client["sourceId"].as_str().context("缺少客户源标识")?;
                match method {
                    "getBgpSessions" | "getBgpInstances" => {
                        topology::owners(db, &client, method == "getBgpInstances")
                    }
                    "getBgpStatisticsReports" | "getBgpInstanceStatisticsReports" => {
                        let mut reports = list(
                            db,
                            "SELECT data FROM statistics WHERE src=? AND (rib=0)=?",
                            params![src, method == "getBgpInstanceStatisticsReports"],
                        )?;
                        for report in reports.as_array_mut().unwrap() {
                            report["client"] = client.clone();
                        }
                        Ok(reports)
                    }
                    "getBgpRoutes"
                    | "getBgpInstanceRoutes"
                    | "getBgpRouteDetail"
                    | "getBgpInstanceRouteDetail"
                    | "purgeStaleBgpRoutes"
                    | "purgeStaleBgpInstanceRoutes" => {
                        routes::request(db, &client, method, args, emit)
                    }
                    _ => bail!("未知 BMP 方法"),
                }
            }
        }
    }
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

fn client(db: &Connection, selector: &Value) -> Result<Option<Value>> {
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
