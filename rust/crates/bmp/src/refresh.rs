//! Refresh deadlines never run against an offline source. A replacement
//! connection arms a grace period even when it does not re-advertise a peer.
use crate::{store::invalidate, topology, Emit};
use anyhow::Result;
use rusqlite::{params, Connection};
use serde_json::Value;

pub fn connect(db: &Connection, src: &str) -> Result<()> {
    db.execute(
        "UPDATE epochs SET started=? WHERE scope IN (SELECT id FROM scopes WHERE src=?)",
        params![chrono::Utc::now().timestamp_millis(), src],
    )?;
    Ok(())
}

pub fn disconnect(db: &Connection, src: &str) -> Result<()> {
    db.execute(
        "UPDATE epochs SET started=NULL,state='down',reason='bmp-session-close'
                WHERE scope IN (SELECT id FROM scopes WHERE src=?)",
        [src],
    )?;
    Ok(())
}

pub fn start(db: &Connection, scope: &str, peer_up: bool) -> Result<()> {
    db.prepare_cached(
        "UPDATE epochs SET state='syncing',epoch=epoch+1,reason=NULL,started=?
         WHERE scope=? AND (? OR state IN ('down','stale'))",
    )?
    .execute(params![
        chrono::Utc::now().timestamp_millis(),
        scope,
        peer_up
    ])?;
    Ok(())
}

pub fn end(db: &Connection, scope: &str) -> Result<usize> {
    db.execute(
        "UPDATE epochs SET started=NULL,state='ready',eor=epoch,reason=NULL WHERE scope=?",
        [scope],
    )?;
    purge(db, scope)
}

pub fn down(db: &Connection, scope: &str, reason: &str) -> Result<()> {
    db.execute(
        "UPDATE epochs SET started=NULL,state='stale',reason=? WHERE scope=?",
        params![reason, scope],
    )?;
    Ok(())
}

pub fn purge(db: &Connection, scope: &str) -> Result<usize> {
    Ok(db.execute(
        "DELETE FROM routes WHERE scope=? AND staleAt IS NOT NULL",
        [scope],
    )?)
}

pub fn sweep(db: &Connection, timeout_ms: i64, emit: &Emit) -> Result<()> {
    let deadline = chrono::Utc::now().timestamp_millis() - timeout_ms;
    let mut st = db.prepare_cached(
        "SELECT e.scope,e.state,c.data FROM epochs e JOIN scopes s ON e.scope=s.id
         JOIN clients c ON c.src=s.src WHERE c.online AND e.started<=? LIMIT 128",
    )?;
    let expired = st
        .query_map([deadline], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if expired.is_empty() {
        return Ok(());
    }
    let tx = db.unchecked_transaction()?;
    let mut changed = Vec::new();
    for (scope, state, client) in expired {
        // One transaction per sweep, bounded work when an entire table expires.
        let deleted=tx.execute(
            "DELETE FROM routes WHERE id IN (SELECT id FROM routes WHERE scope=? AND staleAt IS NOT NULL LIMIT 5000)",
            [&scope]
        )?;
        if deleted < 5000 {
            let (state, reason) = if state == "down" {
                ("down", "reconnect-refresh-timeout")
            } else {
                ("ready", "refresh-timeout")
            };
            tx.execute(
                "UPDATE epochs SET started=NULL,state=?,reason=? WHERE scope=?",
                params![state, reason, scope],
            )?;
        }
        changed.push((scope, serde_json::from_str::<Value>(&client)?, deleted));
        if deleted >= 5000 {
            break;
        }
    }
    tx.commit()?;
    for (scope, client, count) in changed {
        topology::changed(db, emit, &client, &scope, 0, count)?;
    }
    invalidate(emit);
    Ok(())
}
