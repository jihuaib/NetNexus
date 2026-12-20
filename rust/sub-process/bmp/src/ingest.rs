//! The parser owns all wire state. A writer receives a FIFO of decoded frames
//! for one connection and publishes UI changes only after their transactions commit.
mod diagnostics;
mod parser;

use crate::{
    refresh, routes,
    store::invalidate,
    topology::{self as topo, route_update},
    write::{Scope, Writer},
    Emit,
};
use anyhow::{ensure, Context as _, Result};
use netnexus_bgp_codec::{summary, AddressFamily, BgpUpdate, Context};
use netnexus_bmp_codec::{peer_type, Peer, Tlv};
pub(crate) use parser::Parser;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

#[derive(Default)]
pub(crate) struct Batch {
    pub invalid_frames: u64,
    pub dropped_updates: u64,
    pub diagnostics: VecDeque<Value>,
    open: Option<Value>,
    operations: Vec<Operation>,
    termination: Option<Value>,
}

enum Operation {
    Up {
        peer: Peer,
        families: Vec<AddressFamily>,
        data: String,
    },
    Down(PeerDown),
    Monitor(Monitor),
    Statistics {
        key: String,
        rib: u8,
        report: Value,
    },
}

struct PeerDown {
    key: String,
    loc_rib: bool,
    notification: bool,
    reason: u8,
    data: String,
    tlvs: String,
}

// A BMP frame can carry multiple BGP UPDATEs. Keep the frame intact to
// preserve its savepoint, indexed TLVs and per-frame expansion limit.
struct Monitor {
    peer: Peer,
    peer_data: String,
    updates: Vec<BgpUpdate>,
    context: Context,
    tlvs: Vec<Tlv>,
    marking: u16,
}

struct FrameChanges {
    owners: BTreeSet<String>,
    routes: BTreeMap<String, (u8, usize)>,
}

#[derive(Default)]
pub(crate) struct Client {
    info: Value,
    src: String,
    changes: BTreeMap<String, (u8, usize)>,
    owners: BTreeSet<String>,
}

impl Client {
    pub fn connected(&self) -> bool {
        !self.src.is_empty()
    }

    fn open(&mut self, db: &Connection, info: Value, emit: &Emit) -> Result<()> {
        ensure!(!self.connected(), "重复 BMP Initiation");
        let src = info["sourceId"].as_str().context("缺少 BMP 源标识")?;
        let endpoint = info["connectionKey"]
            .as_str()
            .context("缺少 BMP 连接标识")?;
        let tx = db.unchecked_transaction()?;
        let inserted=tx.execute(
            "INSERT INTO clients(src,connection,online,data) VALUES (?1,?2,1,?3)
             ON CONFLICT(src) DO UPDATE SET connection=excluded.connection,online=1,data=excluded.data
             WHERE clients.online=0",
            params![src,endpoint,info.to_string()]
        )?;
        ensure!(inserted == 1, "已存在相同 BMP 源的连接");
        refresh::connect(&tx, src)?;
        tx.commit()?;
        self.src = src.to_owned();
        self.info = info;
        emit("bmp:initiation", self.info.clone());
        Ok(())
    }

    pub fn close(&mut self, db: &Connection, emit: &Emit) -> Result<()> {
        if !self.connected() {
            return Ok(());
        }
        self.info["isOnline"] = json!(false);
        self.info["connectionState"] = json!("closed");
        let tx = db.unchecked_transaction()?;
        let closed = tx.execute(
            "UPDATE clients SET online=0,data=? WHERE src=? AND online=1
             AND json_extract(data,'$.connectionId')=?",
            params![
                self.info.to_string(),
                self.src,
                self.info["connectionId"].as_str()
            ],
        )?;
        if closed == 0 {
            // A late close must never mark a replacement session's routes stale.
            tracing::debug!(source = %self.src, "忽略已被替换的 BMP 连接关闭事件");
            self.src.clear();
            return Ok(());
        }
        tx.execute(
            "UPDATE owners SET data=json_set(data,'$.isOnline',json('false')) WHERE src=?",
            [&self.src],
        )?;
        let stale = refresh::mark_stale(&tx, &self.src, None, "bmp-session-close")?;
        refresh::disconnect(&tx, &self.src)?;
        tx.commit()?;
        tracing::info!(source = %self.src, stale, "BMP 源已离线，路由已标记为陈旧");
        self.src.clear();
        emit("bmp:termination", self.info.clone());
        invalidate(emit);
        Ok(())
    }

    pub fn flush(&mut self, db: &Connection, emit: &Emit) -> Result<()> {
        let changed = !self.changes.is_empty() || !self.owners.is_empty();
        for owner in std::mem::take(&mut self.owners) {
            topo::updated(db, emit, &self.info, &owner)?;
        }
        for (scope, (kind, count)) in std::mem::take(&mut self.changes) {
            topo::changed(db, emit, &self.info, &scope, kind, count)?;
        }
        if changed {
            invalidate(emit)
        }
        Ok(())
    }

    pub fn apply(&mut self, db: &Connection, batch: Batch, emit: &Emit) -> Result<bool> {
        if let Some(info) = batch.open {
            self.open(db, info, emit)?;
        }
        ensure!(self.connected(), "BMP 连接未建立");
        let mut pending = batch.operations.into_iter().peekable();
        while let Some(first) = pending.next() {
            match first {
                Operation::Monitor(frame) => {
                    let following = std::iter::from_fn(|| {
                        match pending.next_if(|op| matches!(op, Operation::Monitor(_))) {
                            Some(Operation::Monitor(frame)) => Some(frame),
                            _ => None,
                        }
                    });
                    self.monitor_batch(db, std::iter::once(frame).chain(following))?;
                }
                Operation::Up {
                    peer,
                    families,
                    data,
                } => self.establish(db, &peer, &families, &data)?,
                Operation::Down(down) => self.peer_down(db, down)?,
                Operation::Statistics {
                    key,
                    rib,
                    mut report,
                } => {
                    // Each RIB may have last reported on a different connection.
                    // Retain its provenance even after clients.data is replaced.
                    report["client"] = json!({"connectionId": self.info["connectionId"]});
                    db.execute(
                        "INSERT OR REPLACE INTO statistics(src,owner,rib,data) VALUES(?,?,?,?)",
                        params![self.src, key, rib, report.to_string()],
                    )?;
                    report.as_object_mut().unwrap().remove("client");
                    topo::event(emit, &self.info, "bmp:statisticsReport", report);
                }
            }
        }
        if let Some(tlvs) = batch.termination {
            self.info["terminationTlvs"] = tlvs;
            return Ok(true);
        }
        Ok(false)
    }

    fn establish(
        &mut self,
        db: &Connection,
        peer: &Peer,
        families: &[AddressFamily],
        data: &str,
    ) -> Result<()> {
        let mut owners = BTreeSet::new();
        let mut changes = BTreeMap::new();
        let tx = db.unchecked_transaction()?;
        for af in families {
            let owner = topo::owner(peer, *af);
            tx.execute("INSERT INTO owners VALUES(?,?,?,?) ON CONFLICT(src,owner) DO UPDATE SET data=excluded.data",
                        params![self.src,owner,peer.peer_type == peer_type::LOC_RIB,data])?;
            let (scope, created) = topo::ensure_scope(&tx, &self.src, peer, *af)?;
            if !created {
                refresh::start(&tx, &scope, true)?;
                let count = refresh::mark_stale(&tx, &self.src, Some(&scope), "peer-up")?;
                if count > 0 {
                    changes.insert(scope, (route_update::STALE, count));
                }
            }
            owners.insert(owner);
        }
        tx.commit()?;
        tracing::info!(source = %self.src, peer = %diagnostics::peer(peer), families = families.len(),
            stale = changes.values().map(|(_, count)| count).sum::<usize>(), "BMP Peer Up 已提交");
        self.owners.extend(owners);
        self.changes.extend(changes);

        Ok(())
    }

    fn peer_down(&mut self, db: &Connection, down: PeerDown) -> Result<()> {
        let PeerDown {
            key,
            loc_rib,
            notification,
            reason,
            data,
            tlvs,
        } = down;
        let mut owners = BTreeSet::new();
        let mut changes = BTreeMap::new();
        let tx = db.unchecked_transaction()?;
        let mut st = tx.prepare(
            "SELECT id,owner FROM scopes WHERE src=? AND (owner=? OR (rib=0 AND owner LIKE ?))",
        )?;
        let mut rows = st.query(params![self.src, key, format!("{key}%")])?;
        while let Some(row) = rows.next()? {
            let (scope, owner): (String, String) = row.try_into()?;
            let reason_text = if loc_rib {
                "loc-rib-peer-down"
            } else {
                "peer-down"
            };
            refresh::down(&tx, &scope, reason_text)?;
            let count = if notification && !loc_rib {
                tx.execute(
                    "DELETE FROM routes WHERE scope=(SELECT seq FROM scopes WHERE id=?)",
                    [&scope],
                )?
            } else {
                refresh::mark_stale(&tx, &self.src, Some(&scope), reason_text)?
            };
            tx.execute(
                "UPDATE owners SET data=json_set(data,'$.isOnline',json('false'),
                            '$.peerDownReason',?,'$.peerDownData',?,'$.peerDownTlvs',json(?))
                            WHERE src=? AND owner=?",
                params![reason, data, tlvs, self.src, owner],
            )?;
            owners.insert(owner);
            changes.insert(
                scope,
                (
                    if notification {
                        route_update::DELETE
                    } else {
                        route_update::STALE
                    },
                    count,
                ),
            );
        }
        drop(rows);
        drop(st);
        refresh::collect(&tx)?;
        tx.commit()?;
        tracing::info!(source = %self.src, peer = %key, reason, notification_only = notification, scopes = changes.len(),
            routes = changes.values().map(|(_, count)| count).sum::<usize>(),
            action = if notification && !loc_rib { "purge" } else { "mark-stale" },
            "BMP Peer Down 已提交");
        self.owners.extend(owners);
        self.changes.extend(changes);

        Ok(())
    }

    // Each read is already bounded by read_batch. Coalesce adjacent monitoring
    // frames only, keeping peer events and session boundaries in wire order.
    fn monitor_batch(
        &mut self,
        db: &Connection,
        frames: impl Iterator<Item = Monitor>,
    ) -> Result<()> {
        let mut tx = db.unchecked_transaction()?;
        let mut committed = Vec::new();
        let mut result = Ok(());
        for frame in frames {
            let point = tx.savepoint()?;
            let peer = frame.peer;
            match self.monitor(&point, frame) {
                Ok(changes) => {
                    point.commit()?;
                    committed.push(changes);
                }
                Err(error) => {
                    // Roll back this frame but commit all preceding good frames.
                    point.finish()?;
                    tracing::error!(source = %self.src, peer = %diagnostics::peer(&peer),
                        reason = %crate::failure_reason(&error), "BMP Route Monitoring 写入失败，本帧已回滚");
                    result = Err(error);
                    break;
                }
            }
        }
        refresh::collect(&tx)?;
        tx.commit()?;
        tracing::debug!(source = %self.src, frames = committed.len(),
            scope_changes = committed.iter().map(|frame| frame.routes.len()).sum::<usize>(),
            "BMP Route Monitoring 批次已提交");
        for frame in committed {
            self.owners.extend(frame.owners);
            for (scope, (kind, count)) in frame.routes {
                self.changes.entry(scope).or_insert((kind, 0)).1 += count;
            }
        }
        result
    }

    fn monitor(&self, tx: &Connection, frame: Monitor) -> Result<FrameChanges> {
        let Monitor {
            peer,
            peer_data,
            updates,
            context,
            tlvs,
            marking,
        } = frame;
        let mut owners = BTreeSet::new();
        let mut changes = BTreeMap::new();
        let mut writer = Writer::new(tx)?;
        for update in updates {
            let mut scopes = HashMap::new();
            let mut scope = |af: AddressFamily| -> Result<Scope> {
                if let Some(s) = scopes.get(&af) {
                    return Ok(Scope::clone(s));
                }
                let owner = topo::owner(&peer, af);
                let changed = tx
                    .prepare_cached(
                        "INSERT INTO owners VALUES(?,?,?,?) ON CONFLICT(src,owner)
                             DO UPDATE SET data=json_set(data,'$.isOnline',json('true'))
                             WHERE json_extract(data,'$.isOnline')=0",
                    )?
                    .execute(params![
                        self.src,
                        owner,
                        peer.peer_type == peer_type::LOC_RIB,
                        peer_data
                    ])?;
                let (s, added) = topo::ensure_scope(tx, &self.src, &peer, af)?;
                if !added {
                    refresh::start(tx, &s, false)?;
                }
                if added || changed > 0 {
                    owners.insert(owner);
                }
                let s = Scope::load(tx, s)?;
                scopes.insert(af, s.clone());
                Ok(s)
            };
            for nlri in &update.withdrawn {
                let s = scope(nlri.family)?;
                tx.prepare_cached("DELETE FROM routes WHERE scope=? AND key=?")?
                    .execute(params![s.seq, routes::key(nlri)])?;
                changes.entry(s.id).or_insert((route_update::DELETE, 0)).1 += 1;
            }
            writer.announce(&update, &context, &tlvs, marking, |af, count| {
                let s = scope(af)?;
                changes
                    .entry(s.id.clone())
                    .or_insert((route_update::UPDATE, 0))
                    .1 += count;
                Ok(s)
            })?;
            if let Some(af) = update.eor {
                let s = scope(af)?;
                let count = refresh::end(tx, &s.id)?;
                tracing::debug!(source = %self.src, scope = %s.id, family = %summary::family(&af),
                    stale = count, "BMP End-of-RIB 陈旧路由清理等待提交");
                if count > 0 {
                    changes.insert(s.id, (0, count));
                }
            }
        }
        Ok(FrameChanges {
            owners,
            routes: changes,
        })
    }
}
