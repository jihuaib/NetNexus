//! SQLite is the sole source of truth for all three record types. State, records
//! and cache serial advance in the same transaction. Nothing is loaded at startup.
mod fields;
mod import;
pub mod model;
mod read;
mod write;

use crate::{rtr::wire::MAX_LEGACY_PROVIDER_ASNS, Operation};
use anyhow::{bail, ensure, Result};
pub use model::Delta;
use read::Snapshot;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

const SCHEMA_VERSION: i64 = 1;
const SQLITE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const PROGRESS_INTERVAL_OPS: i32 = 10_000;
const READ_CACHE_KIB: i32 = 4 * 1024;
const WRITE_CACHE_KIB: i32 = 32 * 1024;
const CHECKPOINT_PAGES: i32 = 2000;

#[derive(Clone)]
pub struct Store {
    path: PathBuf,
    cancelled: Arc<AtomicBool>,
    legacy: bool,
}

// Index only ASPAs which cannot be represented by the legacy provider count.
// Using the same predicate for lookup keeps startup independent of total rows.
fn legacy_overflow() -> String {
    format!("json_array_length(providers) > {MAX_LEGACY_PROVIDER_ASNS}")
}

fn validate_legacy(db: &Connection) -> Result<()> {
    let query = format!(
        "SELECT customer_asn FROM rpki_aspas WHERE {} LIMIT 1",
        legacy_overflow()
    );
    if let Some(customer) = db
        .query_row(&query, [], |row| row.get::<_, u32>(0))
        .optional()?
    {
        bail!("AS{customer} 的 Provider AS 数量超过旧版 ASPA 上限 {MAX_LEGACY_PROVIDER_ASNS}，请切换到 latest 格式或减少 Provider AS 数量");
    }
    Ok(())
}

pub struct Outcome {
    pub data: Value,
    pub serial: u32,
    pub changed: bool,
    /// A change without a single-record delta establishes a new cache boundary.
    pub delta: Option<Delta>,
}

impl Outcome {
    fn single(data: Value, delta: Option<Delta>) -> Self {
        Self {
            data,
            serial: 0,
            changed: delta.is_some(),
            delta,
        }
    }

    fn batch(data: Value, changed: bool) -> Self {
        Self {
            data,
            serial: 0,
            changed,
            delta: None,
        }
    }
}

struct State {
    serial: u32,
    roas: i64,
    aspas: i64,
}

impl State {
    fn load(db: &Connection) -> Result<Self> {
        Ok(db.query_row(
            "SELECT cache_serial, roa_count, aspa_count FROM rpki_state WHERE id = 1",
            [],
            |row| {
                Ok(Self {
                    serial: row.get(0)?,
                    roas: row.get(1)?,
                    aspas: row.get(2)?,
                })
            },
        )?)
    }

    fn advance(&mut self, db: &Connection) -> Result<()> {
        self.serial = self.serial.wrapping_add(1);
        db.execute(
            "UPDATE rpki_state SET cache_serial = ?, roa_count = ?, aspa_count = ? WHERE id = 1",
            (self.serial, self.roas, self.aspas),
        )?;
        Ok(())
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, String> {
        let store = Self {
            path: path.to_owned(),
            cancelled: Arc::default(),
            legacy: false,
        };
        store.initialize().map_err(|e| e.to_string())?;
        Ok(store)
    }

    fn initialize(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut db = Connection::open(&self.path)?;
        db.busy_timeout(SQLITE_BUSY_TIMEOUT)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        match version {
            0 => {
                tx.execute_batch(include_str!("schema.sql"))?;
                tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            }
            SCHEMA_VERSION => {
                State::load(&tx)?;
                read::validate_schema(&tx)?;
            }
            _ => bail!("RPKI SQLite schema {version} incompatible with schema {SCHEMA_VERSION}"),
        }
        tx.execute_batch(&format!(
            "CREATE INDEX IF NOT EXISTS aspa_legacy_overflow ON rpki_aspas(customer_asn) WHERE {}",
            legacy_overflow()
        ))?;
        tx.commit()?;
        Ok(())
    }

    pub fn require_legacy(&mut self) -> Result<(), String> {
        self.connect(true)
            .and_then(|db| validate_legacy(&db))
            .map_err(|e| e.to_string())?;
        self.legacy = true;
        Ok(())
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    fn check_running(&self) -> Result<()> {
        ensure!(!self.cancelled.load(Ordering::Acquire), "RPKI 已停止");
        Ok(())
    }

    fn connect(&self, read_only: bool) -> Result<Connection> {
        self.check_running()?;
        let flags = if read_only {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        };
        let db = Connection::open_with_flags(&self.path, flags)?;
        db.busy_timeout(SQLITE_BUSY_TIMEOUT)?;
        db.execute_batch("PRAGMA temp_store=FILE; PRAGMA foreign_keys=ON;")?;
        // Negative SQLite cache sizes specify KiB, independent of page size.
        let cache_kib = if read_only {
            READ_CACHE_KIB
        } else {
            WRITE_CACHE_KIB
        };
        db.pragma_update(None, "cache_size", -cache_kib)?;
        if !read_only {
            db.pragma_update(None, "synchronous", "NORMAL")?;
            db.pragma_update(None, "wal_autocheckpoint", CHECKPOINT_PAGES)?;
        }
        let flag = self.cancelled.clone();
        db.progress_handler(
            PROGRESS_INTERVAL_OPS,
            Some(move || flag.load(Ordering::Acquire)),
        );
        Ok(db)
    }

    pub fn serial(&self) -> Result<u32, String> {
        self.connect(true)
            .and_then(|db| State::load(&db))
            .map(|s| s.serial)
            .map_err(|e| e.to_string())
    }

    pub fn snapshot(&self) -> Result<Snapshot, String> {
        self.connect(true)
            .and_then(Snapshot::begin)
            .map_err(|e| e.to_string())
    }

    pub fn execute(&self, op: Operation, input: &Value) -> Result<Outcome, String> {
        self.run(op, input).map_err(|e| e.to_string())
    }

    fn run(&self, op: Operation, input: &Value) -> Result<Outcome> {
        let read_only = op.is_query();
        let mut db = self.connect(read_only)?;
        if read_only {
            let tx = db.transaction()?;
            let state = State::load(&tx)?;
            let data = match op {
                Operation::Roas => read::page(&tx, input, true, state.roas)?,
                Operation::Aspas => read::page(&tx, input, false, state.aspas)?,
                _ => read::router_keys(&tx)?,
            };
            tx.commit()?;
            return Ok(Outcome {
                data,
                serial: state.serial,
                changed: false,
                delta: None,
            });
        }

        // Parsing and staging never hold the main database write lock.
        let staged = if op.is_import() {
            Some(import::stage(&mut db, op, input, &self.cancelled)?)
        } else {
            None
        };
        self.check_running()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut state = State::load(&tx)?;
        let mut result = if let Some(stage) = staged {
            stage.merge(&tx, &mut state)?
        } else {
            write::execute(&tx, &mut state, op, input)?
        };
        if result.changed {
            if self.legacy && matches!(op, Operation::AddAspa | Operation::ImportAspa) {
                validate_legacy(&tx)?;
            }
            state.advance(&tx)?;
        }
        result.serial = state.serial;
        if result.data.is_object() {
            result.data["cacheSerial"] = result.serial.into();
        }
        self.check_running()?;
        tx.commit()?;
        Ok(result)
    }
}
