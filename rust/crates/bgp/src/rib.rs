//! Persist originated routes and group snapshots atomically. Received Adj-RIB-In
//! rows live in SQLite's temporary schema and never survive their BGP session.
use crate::config::{num_or, string};
use crate::route::Wire;
use crate::route::{route_key, Route};
use anyhow::{ensure, Context as _, Result};
use netnexus_bgp_codec::BgpUpdate;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{json, Value};
use std::{
    net::IpAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone)]
pub struct Rib(Arc<Mutex<Connection>>);

impl Rib {
    pub fn open(file: &Path) -> Result<Self> {
        let conn = Connection::open(file)?;
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS routes (
                family INTEGER NOT NULL,
                id TEXT NOT NULL,
                owner TEXT NOT NULL,
                body TEXT NOT NULL,
                wire TEXT NOT NULL,
                UNIQUE(family, id)
            );
            CREATE INDEX IF NOT EXISTS by_owner ON routes(owner);
            CREATE TABLE IF NOT EXISTS snapshots (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                family INTEGER NOT NULL,
                created INTEGER NOT NULL,
                columns TEXT NOT NULL
            );
            CREATE TEMP TABLE received(
                family INTEGER NOT NULL,
                peer TEXT NOT NULL,
                id TEXT NOT NULL,
                body TEXT NOT NULL,
                UNIQUE(peer, family, id)
            );
            CREATE INDEX temp.by_family ON received(family);
            CREATE TEMP VIEW all_routes AS
                SELECT family, id, body, owner, '' AS peer FROM routes
                UNION ALL SELECT family, id, body, '', peer FROM received;",
        )?;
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
            db.execute("DELETE FROM received WHERE peer=?", [peer.to_string()])?;
            Ok(())
        })
        .await
    }

    pub async fn receive(&self, peer: IpAddr, update: BgpUpdate) -> Result<()> {
        self.run(move |db| {
            let tx = db.transaction()?;
            let peer = peer.to_string();
            if !update.withdrawn.is_empty() {
                let mut remove =
                    tx.prepare_cached("DELETE FROM received WHERE family=? AND peer=? AND id=?")?;
                for nlri in update.withdrawn {
                    remove.execute(params![nlri.family.app_id(), peer, route_key(&nlri)])?;
                }
            }
            if !update.announced.is_empty() {
                let mut upsert = tx.prepare_cached(
                    "INSERT INTO received VALUES(?,?,?,?)
                     ON CONFLICT(peer,family,id) DO UPDATE SET body=excluded.body",
                )?;
                let mut mp_attrs = update.attributes.clone();
                if let Some(hop) = update.mp_next_hop {
                    mp_attrs.next_hop = Some(hop);
                }
                for nlri in update.announced {
                    let family = nlri.family.app_id();
                    let attrs = if family == 1 {
                        &update.attributes
                    } else {
                        &mp_attrs
                    };
                    let mut body = Route::describe(&nlri, attrs);
                    body["peerIp"] = json!(peer);
                    body["source"] = json!("received");
                    upsert.execute(params![family, peer, route_key(&nlri), body.to_string()])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }
}

pub fn count(db: &Connection, family: u8) -> Result<usize> {
    Ok(db.query_row(
        "SELECT count(*) FROM all_routes WHERE family=?",
        [family],
        |row| row.get(0),
    )?)
}

pub fn groups(db: &Connection) -> Result<Value> {
    let mut stmt = db.prepare(
        "SELECT id, name, family, created, columns,
                (SELECT count(*) FROM routes WHERE owner=s.id)
         FROM snapshots AS s ORDER BY created",
    )?;
    let mut rows = stmt.query([])?;
    let mut groups = vec![];
    while let Some(row) = rows.next()? {
        let columns: Value = serde_json::from_str(&row.get::<_, String>(4)?)?;
        groups.push(json!({
            "groupId": row.get::<_, String>(0)?,
            "groupName": row.get::<_, String>(1)?,
            "addressFamily": row.get::<_, u8>(2)?,
            "generatedAt": row.get::<_, i64>(3)?,
            "resultColumns": columns,
            "routeCount": row.get::<_, usize>(5)?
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

pub fn page(db: &Connection, family: u8, args: &[Value]) -> Result<Value> {
    let page = num_or(args.get(1).unwrap_or(&Value::Null), 1)?.max(1);
    let size = num_or(args.get(2).unwrap_or(&Value::Null), 20)?.clamp(1, 10000);
    let offset = u64::from(page - 1) * u64::from(size);
    let options = args.get(3).unwrap_or(&Value::Null);
    let (group, kind) = selected(options)?;
    let peer = options["peerIp"].as_str();
    let clause = " FROM all_routes WHERE family=?1 AND (?2 IS NULL OR owner=?2)
        AND (?3 IS NULL OR json_extract(body,'$.routeType')=?3) AND (?4 IS NULL OR peer=?4)";
    let total: usize = db.query_row(
        &format!("SELECT count(*){clause}"),
        params![family, group, kind, peer],
        |r| r.get(0),
    )?;
    let mut stmt = db.prepare(&format!("SELECT body{clause} LIMIT ? OFFSET ?"))?;
    let mut list = Vec::<Value>::new();
    let mut rows = stmt.query(params![family, group, kind, peer, size, offset])?;
    while let Some(row) = rows.next()? {
        list.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
    }
    Ok(json!({"list": list, "total": total, "page": page, "pageSize": size}))
}

// The table sends only identity fields. EVPN labels and SR Policy segments
// are not part of that identity, so a lookup must not regenerate attributes.
fn lookup(db: &Connection, family: u8, route: &Value, peer: Option<&str>) -> Result<String> {
    if route["routeKey"].is_string()
        || route["rawNlri"].is_string()
        || matches!(family, 1 | 2 | 4 | 5 | 12 | 13 | 16 | 17)
    {
        return Route::lookup(family, route);
    }
    let keys: &[&str] = match family {
        3 => &[
            "routeType",
            "rd",
            "esi",
            "ethernetTagId",
            "macAddress",
            "ipAddress",
            "originatingRouterIp",
            "ip",
            "mask",
        ],
        6 | 7 => &[
            "rd",
            "routeType",
            "sourceAs",
            "sourceIp",
            "groupIp",
            "originatingRouterIp",
            "leafRouteKey",
        ],
        8 | 9 => &["ip", "mask", "dqpn"],
        18 | 19 => &["distinguisher", "color", "endpoint"],
        20 => &["rd", "originatingRouterIp", "groupIp"],
        21 | 22 => &["ip", "mask"],
        _ => anyhow::bail!("缺少路由标识"),
    };
    let mut stmt =
        db.prepare("SELECT id,body FROM all_routes WHERE family=?1 AND (?2 IS NULL OR peer=?2)")?;
    let mut rows = stmt.query(params![family, peer])?;
    while let Some(row) = rows.next()? {
        let body: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
        if keys.iter().all(|&key| {
            let val = if key == "ip" && route[key].is_null() {
                &route["prefix"]
            } else {
                &route[key]
            };
            let field = &body[key];
            val == field
                || (val.as_str().and_then(|s| s.parse::<u64>().ok()) == field.as_u64()
                    && field.is_u64())
                || (val.is_u64()
                    && field.as_str().and_then(|s| s.parse::<u64>().ok()) == val.as_u64())
                || (val.is_null() && field == "")
        }) {
            return Ok(row.get(0)?);
        }
    }
    anyhow::bail!("路由不存在")
}

pub fn delete_one(db: &mut Connection, family: u8, c: &Value) -> Result<Value> {
    let tx = db.transaction()?;
    let id = lookup(&tx, family, c, Some(""))?;
    let n = tx.execute(
        "DELETE FROM routes WHERE family=?1 AND id=?2 AND (?3 IS NULL OR owner=?3)",
        params![family, id, c["groupId"].as_str()],
    )?;
    remove_empty_groups(&tx, family)?;
    let total = count(&tx, family)?;
    tx.commit()?;
    Ok(json!({"deleted": n, "total": total}))
}

fn remove_empty_groups(tx: &Transaction<'_>, family: u8) -> Result<()> {
    tx.execute(
        "DELETE FROM snapshots WHERE family=?
         AND NOT EXISTS (SELECT 1 FROM routes WHERE owner=snapshots.id)",
        [family],
    )?;
    Ok(())
}

pub fn detail(db: &Connection, family: u8, route: &Value) -> Result<Value> {
    let peer = route["peerIp"].as_str();
    let key = lookup(db, family, route, peer)?;
    let raw: String = db
        .query_row(
            "SELECT body FROM all_routes
         WHERE family=?1 AND id=?2 AND (?3 IS NULL OR peer=?3) LIMIT 1",
            params![family, key, peer],
            |row| row.get(0),
        )
        .optional()?
        .context("路由不存在")?;
    Ok(serde_json::from_str(&raw)?)
}

fn group_id(config: &Value) -> Result<&str> {
    let id = string(&config["groupId"]);
    ensure!(!id.is_empty() && id.len() <= 512, "无效的路由组 ID");
    Ok(id)
}

pub fn withdraw(db: &mut Connection, config: &Value) -> Result<Value> {
    let id = group_id(config)?;
    let tx = db.transaction()?;
    let n = tx.execute("DELETE FROM routes WHERE owner=?", [id])?;
    tx.execute("DELETE FROM snapshots WHERE id=?", [id])?;
    tx.commit()?;
    Ok(json!({"deleted": n}))
}

pub fn clear(db: &mut Connection, family: u8, options: &Value) -> Result<Value> {
    let (group, kind) = selected(options)?;
    let tx = db.transaction()?;
    let n = tx.execute(
        "DELETE FROM routes WHERE family=?1 AND (?2 IS NULL OR owner=?2)
        AND (?3 IS NULL OR json_extract(body,'$.routeType')=?3)",
        params![family, group, kind],
    )?;
    remove_empty_groups(&tx, family)?;
    let total = count(&tx, family)?;
    tx.commit()?;
    Ok(json!({"deleted": n, "total": total}))
}

pub fn local_routes(db: &Connection, family: u8, group: Option<&str>) -> Result<Vec<Wire>> {
    let mut stmt = db.prepare(
        "SELECT wire FROM routes WHERE family=?1 AND (?2 IS NULL OR owner=?2) ORDER BY rowid",
    )?;
    let mut rows = stmt.query(params![family, group])?;
    let mut result = vec![];
    while let Some(row) = rows.next()? {
        result.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
    }
    Ok(result)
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
        "INSERT OR REPLACE INTO snapshots VALUES(?,?,?,?,?)",
        params![id, name, family, now, columns.to_string()],
    )?;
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
    for entry in routes {
        let route = entry?;
        let id = route_key(&route.nlri);
        let previous: Option<(String, String, String)> = tx
            .prepare_cached("SELECT owner,body,wire FROM routes WHERE family=? AND id=?")?
            .query_row(params![family, id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        ensure!(
            previous
                .as_ref()
                .is_none_or(|(existing, ..)| existing == owner),
            "路由已属于其他路由组，请先撤销后重试"
        );
        if delete {
            deleted += tx
                .prepare_cached("DELETE FROM routes WHERE family=? AND id=?")?
                .execute(params![family, id])?;
            continue;
        }
        if replace {
            let inserted = tx
                .prepare_cached("INSERT OR IGNORE INTO generated VALUES(?)")?
                .execute([&id])?;
            ensure!(inserted > 0, "路由组中出现重复前缀和路径 ID");
        }
        let body = route.body.to_string();
        let wire =
            serde_json::to_string(&(route.nlri, route.attributes, route.mp_reach, route.prepend))?;
        match previous {
            Some((_, value, previous_wire)) if value == body && previous_wire == wire => {
                unchanged += 1;
                continue;
            }
            Some(_) => updated += 1,
            None => added += 1,
        }
        tx.prepare_cached(
            "INSERT INTO routes VALUES(?,?,?,?,?)
             ON CONFLICT(family,id) DO UPDATE SET body=excluded.body, wire=excluded.wire",
        )?
        .execute(params![family, id, owner, body, wire])?;
    }
    if replace {
        deleted += tx.execute(
            "DELETE FROM routes WHERE owner=? AND id NOT IN (SELECT id FROM generated)",
            [owner],
        )?;
        tx.execute("DELETE FROM generated", [])?;
    }
    let total = count(&tx, family)?;
    tx.commit()?;
    Ok(json!({
        "added": added,
        "updated": updated,
        "unchanged": unchanged,
        "deleted": deleted,
        "total": total
    }))
}
