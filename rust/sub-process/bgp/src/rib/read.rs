//! Local routes come first, then inbound paths in arrival order. Resolve the
//! requested slice in each partition before decoding any attributes.
use super::{
    record::{Reader, Source},
    selected,
};
use crate::{
    config::num_or,
    route::{Route, Wire},
};
use anyhow::Result;
use rusqlite::{params, params_from_iter, types::Value as Sql, Connection};
use serde_json::{json, Value};

pub fn count(db: &Connection, family: u8) -> Result<usize> {
    Ok(db.query_row(
        "SELECT n + (SELECT coalesce(sum(n),0) FROM received_counts WHERE family=?1)
         FROM families WHERE family=?1",
        [family],
        |r| r.get(0),
    )?)
}

struct Partition {
    source: Source,
    clause: String,
    args: Vec<Sql>,
}

impl Partition {
    fn local(family: u8, group: Option<&str>) -> Self {
        let mut part = Self {
            source: Source::Local,
            clause: format!(" FROM routes_{family} WHERE 1"),
            args: vec![],
        };
        if let Some(owner) = group {
            part.filter("owner", owner.to_owned());
        }
        part
    }

    fn tables(family: u8, peer: Option<&str>, group: Option<&str>) -> Vec<Self> {
        let mut parts = Vec::new();
        if peer.is_none_or(str::is_empty) {
            parts.push(Self::local(family, group));
        }
        if peer != Some("") && group.is_none_or(str::is_empty) {
            let mut received = Self {
                source: Source::Received,
                clause: " FROM received WHERE family=?".into(),
                args: vec![family.into()],
            };
            if let Some(peer) = peer {
                received.filter("peer", peer.to_owned());
            }
            parts.push(received);
        }
        parts
    }

    fn filter(&mut self, column: &str, value: impl Into<Sql>) {
        self.clause.push_str(&format!(" AND {column}=?"));
        self.args.push(value.into());
    }

    fn select(&self) -> String {
        let extra = match self.source {
            Source::Local => "extra,NULL",
            Source::Received => "NULL,peer",
        };
        format!("SELECT nlri,flags,attr,{extra},id{}", self.clause)
    }

    fn total(
        &self,
        db: &Connection,
        family: u8,
        group: Option<&str>,
        peer: Option<&str>,
        kind: Option<u32>,
    ) -> Result<u64> {
        if kind.is_some() || (matches!(self.source, Source::Local) && group == Some("")) {
            return Ok(db.query_row(
                &format!("SELECT count(*){}", self.clause),
                params_from_iter(&self.args),
                |r| r.get(0),
            )?);
        }
        let total = match (self.source, group) {
            (Source::Local, Some(id)) => db.query_row(
                "SELECT coalesce((SELECT n FROM snapshots WHERE family=? AND id=?),0)",
                params![family, id],
                |r| r.get(0),
            )?,
            (Source::Local, None) => {
                db.query_row("SELECT n FROM families WHERE family=?", [family], |r| {
                    r.get(0)
                })?
            }
            (Source::Received, _) => db.query_row(
                "SELECT coalesce(sum(n),0) FROM received_counts
                 WHERE family=?1 AND (?2 IS NULL OR peer=?2)",
                params![family, peer],
                |r| r.get(0),
            )?,
        };
        Ok(total)
    }
}

pub fn page(db: &Connection, family: u8, args: &[Value]) -> Result<Value> {
    let page = num_or(args.get(1).unwrap_or(&Value::Null), 1)?.max(1);
    let size = num_or(args.get(2).unwrap_or(&Value::Null), 20)?.clamp(1, 10000);
    let mut offset = u64::from(page - 1) * u64::from(size);
    let options = args.get(3).unwrap_or(&Value::Null);
    let (group, kind) = selected(options)?;
    let peer = options["peerIp"].as_str();
    let mut total = 0;
    let mut list = vec![];
    for mut part in Partition::tables(family, peer, group) {
        if let Some(kind) = kind {
            part.filter("kind", kind);
        }
        let n = part.total(db, family, group, peer, kind)?;
        total += n;
        if offset >= n {
            offset -= n;
            continue;
        }
        let left = size as usize - list.len();
        if left == 0 {
            continue;
        }
        let mut stmt =
            db.prepare_cached(&format!("{} ORDER BY seq LIMIT ? OFFSET ?", part.select()))?;
        part.args
            .extend([Sql::Integer(left as i64), Sql::Integer(offset as i64)]);
        let mut rows = stmt.query(params_from_iter(&part.args))?;
        let mut reader = Reader::new(db, family, part.source)?;
        while let Some(row) = rows.next()? {
            list.push(reader.describe(row)?);
        }
        offset = 0;
    }
    Ok(json!({"list":list,"total":total,"page":page,"pageSize":size}))
}

pub fn local_routes(db: &Connection, family: u8, group: Option<&str>) -> Result<Vec<Wire>> {
    let part = Partition::local(family, group);
    let mut stmt = db.prepare(&format!(
        "SELECT nlri,flags,attr{} ORDER BY seq",
        part.clause
    ))?;
    let mut rows = stmt.query(params_from_iter(&part.args))?;
    let mut reader = Reader::new(db, family, Source::Local)?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        result.push(reader.wire(row)?);
    }
    Ok(result)
}

// The UI may send just the composite identity for a structured NLRI.
// Do not regenerate labels or SR Policy attributes when matching it.
pub(super) fn key(family: u8, route: &Value) -> Result<Option<String>> {
    if route["routeKey"].is_string()
        || route["rawNlri"].is_string()
        || matches!(family, 1 | 2 | 4 | 5 | 12 | 13 | 16 | 17)
    {
        return Ok(Some(Route::lookup(family, route)?));
    }
    Ok(None)
}

fn matches_identity(family: u8, route: &Value, body: &Value) -> Result<bool> {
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
    Ok(keys.iter().all(|&key| {
        let val = if key == "ip" && route[key].is_null() {
            &route["prefix"]
        } else {
            &route[key]
        };
        let field = &body[key];
        val == field
            || (val.as_str().and_then(|s| s.parse::<u64>().ok()) == field.as_u64()
                && field.is_u64())
            || (val.is_u64() && field.as_str().and_then(|s| s.parse::<u64>().ok()) == val.as_u64())
            || (val.is_null() && field == "")
    }))
}

pub(super) fn find(
    db: &Connection,
    family: u8,
    route: &Value,
    peer: Option<&str>,
    key: Option<&str>,
) -> Result<(String, Value)> {
    for mut part in Partition::tables(family, peer, None) {
        if let Some(key) = key {
            part.filter("id", key.to_owned());
        }
        let mut stmt = db.prepare(&format!("{} ORDER BY seq", part.select()))?;
        let mut rows = stmt.query(params_from_iter(&part.args))?;
        let mut reader = Reader::new(db, family, part.source)?;
        while let Some(row) = rows.next()? {
            let body = reader.describe(row)?;
            if key.is_some() || matches_identity(family, route, &body)? {
                return Ok((row.get(5)?, body));
            }
        }
    }
    anyhow::bail!("路由不存在")
}

pub fn detail(db: &Connection, family: u8, route: &Value) -> Result<Value> {
    let key = key(family, route)?;
    Ok(find(db, family, route, route["peerIp"].as_str(), key.as_deref())?.1)
}
