//! Durable SNMPv3 authoritative engine state, separate from imported MIBs and credentials.
use async_snmp::{
    generate_engine_id, AuthoritativeEngine, LocalEngine, PersistedAuthoritativeEngine,
};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::{path::Path, time::Duration};

const UNAVAILABLE: &str = "无法打开 SNMPv3 引擎状态，请检查数据目录和实例占用情况";
const INVALID_STATE: &str = "SNMPv3 引擎状态无效";
const PERSIST_FAILED: &str = "无法更新 SNMPv3 引擎启动次数";

pub fn load(root: &Path) -> Result<LocalEngine, String> {
    std::fs::create_dir_all(root).map_err(|_| UNAVAILABLE)?;
    #[cfg(unix)]
    let root = root.canonicalize().map_err(|_| UNAVAILABLE)?;
    let db = Connection::open_with_flags(
        root.join("snmp-engine.sqlite"),
        OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|_| UNAVAILABLE)?;
    db.busy_timeout(Duration::ZERO).map_err(|_| UNAVAILABLE)?;
    // Keep the connection (and its exclusive lock) inside the engine callback
    // for its lifetime. Even a second process cannot reuse a live boots epoch.
    db.execute_batch(
        "PRAGMA locking_mode=EXCLUSIVE;
         PRAGMA synchronous=FULL;
         BEGIN EXCLUSIVE;
         CREATE TABLE IF NOT EXISTS engine (
            singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
            engine_id BLOB NOT NULL,
            boots INTEGER NOT NULL
         );
         COMMIT;",
    )
    .map_err(|_| UNAVAILABLE)?;
    let previous = db
        .query_row(
            "SELECT engine_id,boots FROM engine WHERE singleton=1",
            [],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, u32>(1)?)),
        )
        .optional()
        .map_err(|_| INVALID_STATE)?;
    let persist = move |state: &PersistedAuthoritativeEngine| {
        db.execute(
            "INSERT OR REPLACE INTO engine(singleton, engine_id, boots) VALUES(1,?1,?2)",
            params![state.engine_id(), state.engine_boots()],
        )
        .map(|_| ())
    };
    let engine = match previous {
        Some((id, boots)) => {
            let previous =
                PersistedAuthoritativeEngine::new(id, boots).map_err(|_| INVALID_STATE)?;
            AuthoritativeEngine::restart(previous, persist)
        }
        None => {
            AuthoritativeEngine::install(generate_engine_id().map_err(|_| INVALID_STATE)?, persist)
        }
    }
    .map_err(|_| PERSIST_FAILED)?;
    LocalEngine::new(engine).map_err(|_| INVALID_STATE.to_owned())
}
