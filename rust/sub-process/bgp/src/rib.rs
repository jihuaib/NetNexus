//! Persist originated routes and group snapshots atomically. Received Adj-RIB-In
//! rows live in SQLite's temporary schema and never survive their BGP session.
mod read;
mod record;
mod schema;

use crate::config::string;
use crate::route::{route_key, Route};
use anyhow::{ensure, Result};
use netnexus_bgp_codec::BgpUpdate;
use netnexus_route_storage::Interner;
pub use read::*;
use record::Source;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{json, Value};
use std::{
    net::IpAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_GROUP_ID_BYTES: usize = 512;

#[derive(Clone)]
pub struct Rib(Arc<Mutex<Connection>>);

impl Rib {
    pub fn open(file: &Path) -> Result<Self> {
        let mut conn = Connection::open(file).inspect_err(|e| {
            tracing::error!(code = ?e.sqlite_error_code(), "BGP SQLite 路由库打开失败");
        })?;
        schema::open(&mut conn).inspect_err(|e| {
            tracing::error!(
                code = ?e.downcast_ref::<rusqlite::Error>().and_then(rusqlite::Error::sqlite_error_code),
                "BGP SQLite 路由库初始化失败"
            );
        })?;
        tracing::info!("BGP SQLite 路由库已打开");
        Ok(Self(Arc::new(Mutex::new(conn))))
    }

    pub async fn run<F, R>(&self, operation: F) -> Result<R>
    where
        F: FnOnce(&mut Connection) -> Result<R> + Send + 'static,
        R: Send + 'static,
    {
        let db = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut conn = db.lock().map_err(|_| anyhow::anyhow!("BGP 路由库已关闭"))?;
            operation(&mut conn)
        })
        .await?
    }

    pub async fn reset_peer(&self, peer: IpAddr) -> Result<()> {
        self.run(move |db| {
            let tx = db.transaction()?;
            let deleted = tx.execute("DELETE FROM received WHERE peer=?", [peer.to_string()])?;
            Source::Received.dictionary().collect(&tx)?;
            tx.commit()?;
            tracing::info!(%peer, deleted, "BGP 邻居路由已清理");
            Ok(())
        })
        .await
    }

    pub async fn receive(&self, peer: IpAddr, update: BgpUpdate) -> Result<()> {
        self.run(move |db| {
            let tx = db.transaction()?;
            let peer = peer.to_string();
            let announced = update.announced.len();
            let withdrawn = update.withdrawn.len();
            if !update.withdrawn.is_empty() {
                let mut remove =
                    tx.prepare_cached("DELETE FROM received WHERE family=? AND peer=? AND id=?")?;
                for nlri in update.withdrawn {
                    remove.execute(params![nlri.family.app_id(), peer, route_key(&nlri)])?;
                }
            }
            if !update.announced.is_empty() {
                let mut attrs = Interner::new(&tx, Source::Received.dictionary())?;
                let mut upsert = tx.prepare_cached(
                    "INSERT INTO received(family,peer,id,attr,nlri,flags,kind)
                     VALUES(?,?,?,?,?,?,?)
                     ON CONFLICT(peer,family,id) DO UPDATE SET attr=excluded.attr,
                     nlri=excluded.nlri,flags=excluded.flags,kind=excluded.kind",
                )?;
                let mut mp_attrs = update.attributes.clone();
                if let Some(hop) = update.mp_next_hop {
                    mp_attrs.next_hop = Some(hop);
                }
                for nlri in update.announced {
                    let family = nlri.family.app_id();
                    let attr = attrs.id(if family == crate::config::family_id::IPV4_UNICAST {
                        &update.attributes
                    } else {
                        &mp_attrs
                    })?;
                    let (bytes, flags) = record::encode(&nlri, false, Default::default())?;
                    upsert.execute(params![
                        family,
                        peer,
                        route_key(&nlri),
                        attr,
                        bytes,
                        flags,
                        nlri.route_type()
                    ])?;
                }
            }
            Source::Received.dictionary().collect(&tx)?;
            tx.commit()?;
            tracing::debug!(%peer, announced, withdrawn, "BGP 接收路由已提交");
            Ok(())
        })
        .await
    }
}

pub fn groups(db: &Connection) -> Result<Value> {
    let mut stmt = db.prepare(
        "SELECT id, name, family, created, columns, n
         FROM snapshots ORDER BY created",
    )?;
    let mut rows = stmt.query([])?;
    let mut groups = vec![];
    while let Some(row) = rows.next()? {
        let (id, name, family, created, columns, count): (String, String, u8, i64, String, usize) =
            row.try_into()?;
        let columns: Value = serde_json::from_str(&columns)?;
        groups.push(json!({
            "groupId": id,
            "groupName": name,
            "addressFamily": family,
            "generatedAt": created,
            "resultColumns": columns,
            "routeCount": count
        }));
    }
    Ok(json!({"groups": groups}))
}

fn selected(options: &Value) -> Result<(Option<&str>, Option<u32>)> {
    let group = options["groupId"].as_str();
    let kind = match &options["routeType"] {
        v if v.is_null() || v == "" => None,
        v => Some(crate::config::number(v)?),
    };
    Ok((group, kind))
}

fn finish(tx: Transaction<'_>, family: u8) -> Result<usize> {
    tx.execute("DELETE FROM snapshots WHERE family=? AND n=0", [family])?;
    Source::Local.dictionary().collect(&tx)?;
    let total = count(&tx, family)?;
    tx.commit()?;
    Ok(total)
}

// A peer can advertise an identical key. A withdrawal request for that
// received row must not remove an independently originated local route.
fn ensure_local(route: &Value) -> Result<()> {
    ensure!(
        route["peerIp"].as_str().is_none_or(str::is_empty),
        "无法删除邻居接收的路由"
    );
    Ok(())
}

pub fn delete_one(db: &mut Connection, family: u8, c: &Value) -> Result<Value> {
    let tx = db.transaction()?;
    ensure_local(c)?;
    let key = match read::key(family, c)? {
        Some(key) => key,
        None => read::find(&tx, family, c, Some(""), None)?.0,
    };
    let n = tx.execute(
        &format!("DELETE FROM routes_{family} WHERE id=?1 AND (?2 IS NULL OR owner=?2)"),
        params![key, c["groupId"].as_str()],
    )?;
    let total = finish(tx, family)?;
    tracing::info!(family, deleted = n, total, "BGP 本地路由撤销完成");
    Ok(json!({"deleted":n,"total":total}))
}

fn group_id(config: &Value) -> Result<&str> {
    let id = string(&config["groupId"]);
    ensure!(
        !id.is_empty() && id.len() <= MAX_GROUP_ID_BYTES,
        "无效的路由组 ID"
    );
    Ok(id)
}

pub fn withdraw(db: &mut Connection, config: &Value) -> Result<Value> {
    let id = group_id(config)?;
    let tx = db.transaction()?;
    let family: Option<u8> = tx
        .query_row("SELECT family FROM snapshots WHERE id=?", [id], |r| {
            r.get(0)
        })
        .optional()?;
    let Some(family) = family else {
        tracing::info!(deleted = 0, "BGP 路由组不存在，无需撤销");
        return Ok(json!({"deleted":0}));
    };
    let n = tx.execute(&format!("DELETE FROM routes_{family} WHERE owner=?"), [id])?;
    let total = finish(tx, family)?;
    tracing::info!(family, deleted = n, total, "BGP 路由组撤销完成");
    Ok(json!({"deleted":n}))
}

pub fn clear(db: &mut Connection, family: u8, options: &Value) -> Result<Value> {
    ensure_local(options)?;
    let (group, kind) = selected(options)?;
    let tx = db.transaction()?;
    let mut sql = format!("DELETE FROM routes_{family} WHERE 1");
    let mut args: Vec<rusqlite::types::Value> = vec![];
    if let Some(group) = group {
        sql.push_str(" AND owner=?");
        args.push(group.to_owned().into());
    }
    if let Some(kind) = kind {
        sql.push_str(" AND kind=?");
        args.push(kind.into());
    }
    let n = tx.execute(&sql, rusqlite::params_from_iter(args))?;
    let total = finish(tx, family)?;
    tracing::info!(family, deleted = n, total, "BGP 地址族路由清理完成");
    Ok(json!({"deleted":n,"total":total}))
}

// On group replacement, old members not generated in this transaction are withdrawn.
fn snapshot(tx: &Transaction<'_>, family: u8, id: &str, c: &Value) -> Result<()> {
    let name = c["groupName"].as_str().unwrap_or(id);
    let rules: Vec<_> = ["nlriRules", "attributeRules"]
        .iter()
        .flat_map(|key| c[key].as_array().into_iter().flatten())
        .filter_map(|v| v["type"].as_str())
        .collect();
    let mut columns = json!({"rules": rules});
    if !c["routeType"].is_null() {
        columns["routeType"] = json!(crate::config::number(&c["routeType"])?);
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64;
    tx.execute(
        "INSERT INTO snapshots(id,name,family,created,columns) VALUES(?,?,?,?,?)
         ON CONFLICT(id) DO UPDATE SET name=excluded.name,created=excluded.created,columns=excluded.columns",
        params![id, name, family, now, columns.to_string()],
    )?;
    Ok(())
}

fn check_owner(tx: &Transaction<'_>, current: &str, requested: &str) -> Result<()> {
    if current != requested {
        let name = tx
            .query_row("SELECT name FROM snapshots WHERE id=?", [current], |row| {
                row.get::<_, String>(0)
            })
            .optional()?;
        let label = name.as_deref().filter(|s| !s.is_empty()).unwrap_or(current);
        anyhow::bail!("路由已属于其他路由组「{label}」，请先撤销后重试");
    }
    Ok(())
}

pub fn mutate(
    db: &mut Connection,
    family: u8,
    c: &Value,
    routes: impl IntoIterator<Item = Result<Route>>,
    delete: bool,
) -> Result<Value> {
    let tx = db.transaction()?;
    if delete {
        ensure_local(c)?;
        if let Some(rows) = c["routes"].as_array() {
            for row in rows {
                ensure_local(row)?;
            }
        }
    }
    let owner = if c.get("groupId").is_some() {
        group_id(c)?
    } else {
        ""
    };
    let replace = !owner.is_empty() && !delete;
    if replace {
        let old_family: Option<u8> = tx
            .query_row("SELECT family FROM snapshots WHERE id=?", [owner], |r| {
                r.get(0)
            })
            .optional()?;
        ensure!(
            old_family.is_none_or(|f| f == family),
            "路由组已用于其他地址族"
        );
        tx.execute_batch("CREATE TEMP TABLE IF NOT EXISTS generated(id TEXT PRIMARY KEY); DELETE FROM generated;")?;
        snapshot(&tx, family, owner, c)?;
    }
    let (mut added, mut updated, mut unchanged, mut deleted) = (0, 0, 0, 0);

    {
        let mut attrs = Interner::new(&tx, Source::Local.dictionary())?;
        let mut credit = tx.prepare("UPDATE attributes SET refs=refs+? WHERE id=?")?;
        let mut pending = None;

        let mut insert = tx.prepare(&format!(
            "INSERT INTO routes_{family}(id,owner,attr,nlri,flags,extra,kind)
             VALUES(?,?,?,?,?,?,?) ON CONFLICT(id) DO NOTHING"
        ))?;
        let mut update = tx.prepare(&format!(
            "UPDATE routes_{family} SET attr=?3,nlri=?4,flags=?5,extra=?6,kind=?7
             WHERE id=?1 AND owner=?2 AND (attr,nlri,flags,extra,kind) IS NOT (?3,?4,?5,?6,?7)"
        ))?;
        let mut previous = tx.prepare(&format!("SELECT owner FROM routes_{family} WHERE id=?"))?;
        let mut remove = tx.prepare(&format!("DELETE FROM routes_{family} WHERE id=?"))?;
        let mut generated = if replace {
            Some(tx.prepare("INSERT OR IGNORE INTO generated VALUES(?)")?)
        } else {
            None
        };
        for entry in routes {
            let route = entry?;
            ensure!(route.nlri.family.app_id() == family, "路由地址族不匹配");
            let id = route_key(&route.nlri);
            if delete {
                let existing: Option<String> =
                    previous.query_row([&id], |r| r.get(0)).optional()?;
                if let Some(current) = existing {
                    check_owner(&tx, &current, owner)?;
                }
                deleted += remove.execute([&id])?;
                continue;
            }
            if let Some(stmt) = generated.as_mut() {
                ensure!(stmt.execute([&id])? > 0, "路由组中出现重复前缀和路径 ID");
            }
            let attr = attrs.id(&route.attributes)?;
            // Credit an inserted run before any UPDATE trigger can debit it.
            if let Some((id, n)) = pending {
                if id != attr {
                    credit.execute(params![n, id])?;
                    pending = None;
                }
            }
            let (bytes, flags) = record::encode(&route.nlri, route.mp_reach, route.export)?;
            let extra = route
                .overrides
                .as_object()
                .filter(|m| !m.is_empty())
                .map(|_| route.overrides.to_string());
            let kind = route.overrides["routeType"]
                .as_u64()
                .or_else(|| route.nlri.route_type().map(u64::from));
            let args = params![id, owner, attr, bytes, flags, extra, kind];
            if insert.execute(args)? != 0 {
                added += 1;
                pending.get_or_insert((attr, 0usize)).1 += 1;
            } else if update.execute(args)? != 0 {
                updated += 1;
            } else {
                let existing: String = previous.query_row([&id], |r| r.get(0))?;
                check_owner(&tx, &existing, owner)?;
                unchanged += 1;
            }
        }
        if let Some((id, n)) = pending {
            credit.execute(params![n, id])?;
        }
    }
    if added != 0 {
        tx.execute(
            "UPDATE families SET n=n+? WHERE family=?",
            params![added, family],
        )?;
        if replace {
            tx.execute(
                "UPDATE snapshots SET n=n+? WHERE id=?",
                params![added, owner],
            )?;
        }
    }
    if replace {
        let sql = format!(
            "DELETE FROM routes_{family}
             WHERE owner=? AND id NOT IN (SELECT id FROM generated)"
        );
        deleted += tx.execute(&sql, [owner])?;
        tx.execute("DELETE FROM generated", [])?;
    }
    let total = finish(tx, family)?;
    tracing::info!(
        family,
        delete,
        replace,
        added,
        updated,
        unchanged,
        deleted,
        total,
        "BGP 本地路由变更已提交"
    );
    Ok(json!({
        "added": added,
        "updated": updated,
        "unchanged": unchanged,
        "deleted": deleted,
        "total": total
    }))
}
