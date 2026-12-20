//! Local routes come first, then inbound paths in arrival order. Resolve the
//! requested slice in each partition before decoding any attributes.
use super::{
    record::{column, Reader, Source, WIRE_COLUMNS},
    selected,
};
use crate::{
    config::{self, num_or},
    route::{Route, Wire},
};
use anyhow::Result;
use netnexus_bgp_codec::safi;
use rusqlite::{params, params_from_iter, types::Value as Sql, Connection};
use serde_json::{json, Value};

const DEFAULT_PAGE_SIZE: u32 = 20;
const MAX_PAGE_SIZE: u32 = 10_000;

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
        format!("SELECT {WIRE_COLUMNS},{extra},id{}", self.clause)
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
    let [_family, page, size, options] =
        std::array::from_fn(|i| args.get(i).unwrap_or(&Value::Null));
    let page = num_or(page, 1)?.max(1);
    let size = num_or(size, DEFAULT_PAGE_SIZE)?.clamp(1, MAX_PAGE_SIZE);
    let mut offset = u64::from(page - 1) * u64::from(size);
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
        "SELECT {WIRE_COLUMNS}{} ORDER BY seq",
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
        || config::is_prefix_family(config::family(family)?)
    {
        return Ok(Some(Route::lookup(family, route)?));
    }
    if config::family(family)?.safi == safi::QP {
        // A QP lookup needs only its prefix and optional DQPN. Encode its
        // canonical key directly to use the route table's unique index.
        let input = json!({"ip":route["ip"], "prefix":route["prefix"], "mask":route["mask"], "dqpn":route["dqpn"]});
        let mut fields = json!({"dqpn":route["dqpn"]});
        let n = crate::special::generate(
            config::family(family)?,
            &input,
            0,
            &mut fields,
            &mut Default::default(),
            None,
        )?;
        return Ok(Some(crate::route::route_key(&n)));
    }
    Ok(None)
}

fn matches_identity(family: u8, route: &Value, body: &Value) -> Result<bool> {
    let keys: &[&str] = match config::family(family)?.safi {
        safi::EVPN => &[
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
        safi::MVPN => &[
            "rd",
            "routeType",
            "sourceAs",
            "sourceIp",
            "groupIp",
            "originatingRouterIp",
            "leafRouteKey",
        ],
        safi::QP => &["ip", "mask", "dqpn"],
        safi::SR_POLICY => &["distinguisher", "color", "endpoint"],
        safi::MDT => &["rd", "originatingRouterIp", "groupIp"],
        safi::UNREACHABILITY => &["ip", "mask"],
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
                return Ok((row.get(column::ROUTE_ID)?, body));
            }
        }
    }
    anyhow::bail!("路由不存在")
}

pub fn detail(db: &Connection, family: u8, route: &Value) -> Result<Value> {
    let key = key(family, route)?;
    Ok(find(db, family, route, route["peerIp"].as_str(), key.as_deref())?.1)
}

// Keep the paginated view free of dictionary metadata. The references are
// maintained transactionally by the RIB, including replacement and deletion.
pub fn detail_with_attributes(db: &Connection, family: u8, route: &Value) -> Result<Value> {
    let mut body = detail(db, family, route)?;
    let key = body["routeKey"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("缺少路由标识"))?;
    let read = |row: &rusqlite::Row<'_>| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?));
    let (id, refs) = if let Some(peer) = body["peerIp"].as_str() {
        db.query_row("SELECT a.id,a.refs FROM received r JOIN received_attributes a ON r.attr=a.id WHERE r.peer=? AND r.family=? AND r.id=?",params![peer,family,key],read)?
    } else {
        db.query_row(&format!("SELECT a.id,a.refs FROM routes_{family} r JOIN attributes a ON r.attr=a.id WHERE r.id=?"),[key],read)?
    };
    body["attrId"] = json!(id.to_string());
    body["attrRefCount"] = json!(refs);
    Ok(body)
}
