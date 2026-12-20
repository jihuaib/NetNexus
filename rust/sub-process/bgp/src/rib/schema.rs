//! The codec's stable application IDs are the only source of table suffixes.
//! Local RIBs survive a restart. Inbound routes, counters and attributes all
//! belong to this connection, even when both sides carry the same prefix.
use anyhow::{ensure, Result};
use netnexus_bgp_codec::AddressFamily;
use rusqlite::Connection;

const SCHEMA_VERSION: u32 = 2;
const WAL_CHECKPOINT_PAGES: u32 = 2_000;

pub(super) fn open(db: &mut Connection) -> Result<()> {
    let version: u32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    ensure!(
        matches!(version, 0 | SCHEMA_VERSION),
        "不支持的 BGP 路由数据库版本"
    );
    db.execute_batch(&format!(
        "PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
        PRAGMA wal_autocheckpoint={WAL_CHECKPOINT_PAGES};"
    ))?;
    let tx = db.transaction()?;
    if version == 0 {
        tx.execute_batch(include_str!("local.sql"))?;
        for id in (1..=u8::MAX).take_while(|&id| AddressFamily::from_app_id(id).is_some()) {
            tx.execute_batch(&include_str!("family.sql").replace("{family}", &id.to_string()))?;
        }
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    tx.execute_batch(include_str!("received.sql"))?;
    tx.commit()?;
    Ok(())
}
