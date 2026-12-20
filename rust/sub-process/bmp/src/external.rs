//! Read-only BMP views used by the external HTTP API and CLI. Selectors come
//! from protocol fields, never an arbitrary management method or an owner ID.
use crate::{catalog::SourceFile, number, routes, store, topology};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub enum BmpQuery {
    Clients,
    Sessions,
    Instances,
    Routes,
    RouteDetail,
    InstanceRoutes,
    InstanceRouteDetail,
    SessionStatistics,
    InstanceStatistics,
    PersistenceStatus,
    PersistedRoutes,
}

/// Keep the selected owner, counters and routes on one source snapshot.
pub(crate) fn query(dbs: &[SourceFile], kind: BmpQuery, input: &Value) -> Result<Value> {
    use BmpQuery::*;
    match kind {
        PersistenceStatus => bail!("持久化状态由 BMP 服务汇总"),
        Clients => {
            let mut clients = Vec::new();
            for file in dbs {
                let mut rows = store::clients(&file.snapshot()?)?;
                for mut client in rows
                    .as_array_mut()
                    .context("无效的 BMP 客户端列表")?
                    .drain(..)
                {
                    public_client(&mut client)?;
                    clients.push(client);
                }
            }
            clients.sort_by_key(|client| client["isOnline"] != true);
            Ok(Value::Array(clients))
        }
        PersistedRoutes => {
            // This API lists current routes. The historical eventType field
            // does not filter the current snapshot in the Electron API either.
            let mut filter = json!({});
            for name in [
                "sourceId",
                "scopeId",
                "routeId",
                "routeKey",
                "scopeKind",
                "ribType",
                "afi",
                "safi",
                "prefix",
                "page",
                "pageSize",
                "cursor",
                "includeTotal",
                "fromMs",
                "toMs",
            ] {
                if !input[name].is_null() && input[name] != "" {
                    filter[name] = input[name].clone();
                }
            }
            filter["routeState"] = input["routeState"].as_str().unwrap_or("active").into();
            if let Some(kind) = filter["scopeKind"].as_str() {
                ensure!(matches!(kind, "peer" | "loc-rib"), "无效的路由范围");
            }
            routes::read_page_many(dbs, &filter, routes::View::Persisted)
        }
        Sessions | Instances | SessionStatistics | InstanceStatistics => {
            let Some((db, client)) = resolve_client(dbs, &input["client"])? else {
                return Ok(json!([]));
            };
            let db = &db;
            let instance = matches!(kind, Instances | InstanceStatistics);
            let mut owners = topology::owners(db, &client, instance)?;
            for owner in owners.as_array_mut().unwrap() {
                public_owner(owner, instance);
            }
            if matches!(kind, Sessions | Instances) {
                return Ok(owners);
            }
            let mut reports = store::statistics(db, &client, instance)?;
            enrich_reports(&mut reports, &owners, &client, instance);
            Ok(reports)
        }
        Routes | InstanceRoutes | RouteDetail | InstanceRouteDetail => {
            let (db, client) = resolve_client(dbs, &input["client"])?.context("BMP会话不存在")?;
            let db = &db;
            let instance = matches!(kind, InstanceRoutes | InstanceRouteDetail);
            let (scope, summary) = resolve_scope(db, &client, input, instance)?;
            if matches!(kind, RouteDetail | InstanceRouteDetail) {
                let key = input["routeKey"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .context("缺少路由键")?;
                let filter =
                    json!({"scopeId":scope,"routeKey":key,"pageSize":1,"routeState":"all"});
                let mut data = routes::read_page(db, &filter, routes::View::Detail)?;
                return data["list"]
                    .as_array_mut()
                    .and_then(Vec::pop)
                    .context("路由不存在");
            }
            let filter = json!({"scopeId":scope,"page":input["page"],"pageSize":input["pageSize"],
                "routeState":input["routeState"].as_str().unwrap_or("active"),"prefixFilter":input["prefixFilter"]});
            let mut data = routes::read_page(db, &filter, routes::View::Live)?;
            data["summary"] = summary;
            Ok(data)
        }
    }
}

// Authentication settings and matching profile identities are local-only.
fn public_client(client: &mut Value) -> Result<()> {
    client
        .as_object_mut()
        .context("无效的 BMP 客户端")?
        .retain(|key, _| {
            matches!(
                key.as_str(),
                "localIp"
                    | "localPort"
                    | "remoteIp"
                    | "remotePort"
                    | "sysName"
                    | "sysDesc"
                    | "bgpInstanceName"
                    | "bmpVersion"
                    | "bmpV4TlvDraft"
                    | "rawTlvs"
                    | "terminationTlvs"
                    | "receivedAt"
                    | "isOnline"
                    | "sourceId"
                    | "persistentSourceId"
                    | "connectionId"
                    | "persistentConnectionId"
                    | "connectionState"
                    | "clientKey"
                    | "connectionKey"
                    | "transport"
            )
        });
    Ok(())
}

fn resolve_client(dbs: &[SourceFile], input: &Value) -> Result<Option<(Connection, Value)>> {
    let local = input["localIp"].as_str().context("缺少 localIp")?;
    let remote = input["remoteIp"].as_str().context("缺少 remoteIp")?;
    let lp = number(&input["localPort"]).context("缺少 localPort")?;
    let rp = number(&input["remotePort"]).context("缺少 remotePort")?;
    let key = Value::String(format!("connection:{local}|{lp}|{remote}|{rp}"));
    // A disconnected source can share an endpoint with a later session.
    // Prefer the sole online match and reject ties instead of guessing.
    let mut selected = None;
    let mut online = false;
    let mut ambiguous = false;
    for file in dbs {
        let db = file.snapshot()?;
        let Some(client) = store::client(&db, &key)? else {
            continue;
        };
        let live = client["isOnline"] == true;
        if selected.is_some() && live == online {
            ambiguous = true;
        } else if selected.is_none() || live {
            online = live;
            ambiguous = false;
            selected = Some((db, client));
        }
    }
    ensure!(!ambiguous, "BMP 客户端地址匹配多个数据源");
    let Some((db, mut client)) = selected else {
        return Ok(None);
    };
    ensure!(
        client["localIp"] == local
            && client["localPort"] == lp
            && client["remoteIp"] == remote
            && client["remotePort"] == rp,
        "BMP会话不存在"
    );
    public_client(&mut client)?;
    Ok(Some((db, client)))
}

// Statistics may predate a disconnect. Overlay the current topology while
// retaining reports for peers that have not yet announced any routes.
fn enrich_reports(reports: &mut Value, owners: &Value, client: &Value, instance: bool) {
    fn key(owner: &Value) -> (Option<u64>, Option<&str>, Option<&str>, Option<u64>) {
        (
            owner["sessionType"]
                .as_u64()
                .or_else(|| owner["instanceType"].as_u64()),
            owner["sessionRdRaw"]
                .as_str()
                .or_else(|| owner["instanceRdRaw"].as_str()),
            owner["sessionIp"].as_str(),
            owner["sessionAs"].as_u64(),
        )
    }
    let mut current = HashMap::new();
    for owner in owners.as_array().unwrap() {
        // An instance report can span several families of the same RD.
        current.entry(key(owner)).or_insert(owner);
    }
    for report in reports.as_array_mut().unwrap() {
        let entity = &mut report[if instance { "instance" } else { "session" }];
        if let Some(owner) = current.get(&key(entity)) {
            *entity = (*owner).clone();
        } else {
            entity["connectionState"] = client["connectionState"].clone();
            entity["isOnline"] = client["isOnline"].clone();
        }
    }
}

fn public_owner(owner: &mut Value, instance: bool) {
    for name in [
        "recvAddPathMap",
        "sendAddPathMap",
        "addPathReceiveMap",
        "addPathSendMap",
        "addPathMap",
    ] {
        if owner[name].is_null() {
            owner[name] = json!({});
        }
    }
    if instance {
        owner["ribEpoch"] = owner["currentEpoch"].clone();
        owner["isAddPath"] = (owner["isAddPath"] == true).into();
    } else {
        let mut epochs = json!({});
        for scope in owner["routeScopes"].as_array().into_iter().flatten() {
            let key = format!("{}|{}|{}", scope["afi"], scope["safi"], scope["ribType"]);
            epochs[key] = scope["currentEpoch"].clone();
        }
        owner["ribEpochMap"] = epochs;
    }
}

fn resolve_scope(
    db: &Connection,
    client: &Value,
    input: &Value,
    instance: bool,
) -> Result<(String, Value)> {
    let src = client["sourceId"].as_str().context("缺少源标识")?;
    let prefix = if instance { "instance" } else { "session" };
    let owner = &input[prefix];
    let af = number(if instance {
        &owner["addrFamilyType"]
    } else {
        &input["af"]
    })
    .context("无效的 AF")?;
    let family = number(&owner["afi"])
        .zip(number(&owner["safi"]))
        .filter(|_| instance);
    let rib = if instance {
        u64::from(topology::rib_type::LOCAL)
    } else {
        number(&input["ribType"]).context("无效的 RIB")?
    };
    let raw = owner[format!("{prefix}RdRaw")]
        .as_str()
        .filter(|s| !s.is_empty());
    // The same printed RD can have distinct binary encodings. The raw RD
    // disambiguates them. If omitted, require exactly one matching owner.
    mod column {
        pub(super) const ID: usize = 0;
        pub(super) const ACTIVE: usize = 1;
        pub(super) const STALE: usize = 2;
        pub(super) const FAMILY: usize = 3;
        pub(super) const RIB: usize = 4;
        pub(super) const AFI: usize = 5;
        pub(super) const SAFI: usize = 6;
    }
    let mut statement = db.prepare(
        "SELECT s.id,s.active,s.stale,s.af,s.rib,s.afi,s.safi FROM owners o JOIN scopes s USING(src,owner)
         WHERE o.src=?1 AND o.instance=?2
         AND coalesce(json_extract(o.data,'$.sessionType'),json_extract(o.data,'$.instanceType'))=?3
         AND coalesce(json_extract(o.data,'$.sessionRd'),json_extract(o.data,'$.instanceRd'))=?4
         AND (?5 IS NULL OR coalesce(json_extract(o.data,'$.sessionRdRaw'),json_extract(o.data,'$.instanceRdRaw'))=?5 COLLATE NOCASE)
         AND (?2 OR (json_extract(o.data,'$.sessionIp')=?6 AND json_extract(o.data,'$.sessionAs')=?7))"
    )?;
    let mut rows = statement.query(params![
        src,
        instance,
        number(&owner[format!("{prefix}Type")]),
        owner[format!("{prefix}Rd")].as_str(),
        raw,
        owner["sessionIp"].as_str(),
        number(&owner["sessionAs"])
    ])?;
    let (mut found_owner, mut found_af) = (false, false);
    let mut selected = None;
    while let Some(row) = rows.next()? {
        found_owner = true;
        if let Some(pair) = family {
            if (row.get(column::AFI)?, row.get(column::SAFI)?) != pair {
                continue;
            }
        } else if row.get::<_, u64>(column::FAMILY)? != af {
            continue;
        }
        found_af = true;
        if row.get::<_, u64>(column::RIB)? != rib {
            continue;
        }
        ensure!(selected.is_none(), "RD 不唯一，请提供原始 RD");
        selected = Some((
            row.get(column::ID)?,
            topology::summary(row.get(column::ACTIVE)?, row.get(column::STALE)?),
        ));
    }
    if let Some(scope) = selected {
        return Ok(scope);
    }
    if instance {
        bail!("BGP实例不存在");
    }
    ensure!(found_owner, "BGP会话不存在");
    ensure!(found_af, "地址族不存在");
    bail!("ribType不存在")
}

/// Keep expensive NLRI, attribute and TLV data off live list responses.
pub(super) fn project(
    route: &mut Value,
    view: routes::View,
    row: &rusqlite::Row<'_>,
) -> Result<()> {
    if route["med"].is_null() {
        route["med"] = 0.into();
    }
    if let Some(labels) = route["labels"].as_array() {
        route["labels"] = if labels.is_empty() {
            Value::Null
        } else {
            let mut text = labels
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join(",");
            text.push_str("(BOS)");
            text.into()
        };
    }
    route["parserValid"] = (number(&route["parseStatus"]).unwrap_or(routes::parse_status::OK)
        & routes::parse_status::ERROR
        == 0)
        .into();
    for name in ["parseErrors", "parseWarnings"] {
        if let Some(items) = route[name].as_array() {
            route[name] = items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
                .into();
        }
    }
    if let Some(bits) = number(&route["pathStatusUnknownBits"]) {
        let names = route["pathStatusText"].as_str().unwrap_or_default();
        if bits != 0 {
            let separator = if names.is_empty() { "" } else { ", " };
            route["pathStatusText"] = format!("{names}{separator}Unknown(0x{bits:08x})").into();
        } else if names.is_empty() && !route["pathStatus"].is_null() {
            route["pathStatusText"] = "None".into();
        }
    }
    let map = route.as_object_mut().context("路由数据无效")?;
    map.entry("parseErrors").or_insert(Value::Null);
    map.entry("parseWarnings").or_insert(Value::Null);
    map.entry("pathStatusNames").or_insert_with(|| json!([]));
    map.entry("pathStatusText").or_insert(Value::Null);
    map.entry("pathStatusUnknownBits").or_insert(0.into());
    if matches!(view, routes::View::Live) {
        map.retain(|key, _| {
            matches!(
                key.as_str(),
                "routeKey"
                    | "displayPrefix"
                    | "addrFamilyType"
                    | "addrFamilyName"
                    | "afi"
                    | "safi"
                    | "ip"
                    | "mask"
                    | "rd"
                    | "rdRaw"
                    | "origin"
                    | "asPath"
                    | "med"
                    | "nextHop"
                    | "pathId"
                    | "labels"
                    | "parseStatus"
                    | "parserValid"
                    | "parseErrors"
                    | "parseWarnings"
                    | "pathStatus"
                    | "pathStatusNames"
                    | "pathStatusText"
                    | "pathStatusUnknownBits"
                    | "pathStatusReason"
                    | "pathStatusReasonName"
                    | "pathStatusReasonText"
                    | "routeTlvCount"
                    | "routeState"
            )
        });
        return Ok(());
    }
    map.entry("staleEpoch").or_insert(Value::Null);
    // Live totals belong to the page, never to an individual route detail.
    if matches!(view, routes::View::Detail) {
        map.remove("summary");
    } else {
        map.entry("summary").or_insert(Value::Null);
    }
    route["pathStatusTlvs"] = Value::Array(
        route["routeTlvs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|tlv| tlv["name"] == "Path Marking")
            .cloned()
            .collect(),
    );
    route["pathStatusReasons"] = if route["pathStatusReason"].is_null() {
        json!([])
    } else {
        json!([{"reasonCode":route["pathStatusReason"], "reasonName":route["pathStatusReasonName"],
            "reasonText":route["pathStatusReasonText"]}])
    };
    route["source"] = serde_json::from_str(&row.get::<_, String>(routes::public_column::SOURCE)?)?;
    route["peer"] = serde_json::from_str(&row.get::<_, String>(routes::public_column::PEER)?)?;
    route["persistentConnectionId"] = row
        .get::<_, Option<String>>(routes::public_column::CONNECTION)?
        .into();
    Ok(())
}
