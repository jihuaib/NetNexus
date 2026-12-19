use crate::{
    number,
    store::{invalidate, now},
    topology::{self as topo, hex},
    Emit,
};
use anyhow::{ensure, Context, Result};
use ipnet::IpNet;
use netnexus_bgp_codec::{Attributes, Nlri, Origin};
use netnexus_bmp_codec::Tlv;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row};
use serde_json::{json, Value};
use std::net::IpAddr;

pub(crate) fn key(route: &Nlri) -> String {
    let path = route.path_id.unwrap_or_default();
    if let Some((ip, mask)) = route.prefix {
        let rd = route
            .rd
            .map_or_else(|| "0:0".into(), |raw| format!("raw:{}", hex(&raw)));
        format!("{path}|{rd}|{ip}|{mask}")
    } else {
        format!(
            "{path}|{}:{}:{}",
            route.family.afi, route.family.safi, route
        )
    }
}

pub(crate) fn attributes(a: &Attributes) -> Value {
    let mut segments = Vec::new();
    for segment in &a.segments {
        let ids = segment.asns.iter().map(u32::to_string).collect::<Vec<_>>();
        segments.push(match segment.kind {
            1 => format!("{{{}}}", ids.join(",")),
            3 => format!("({})", ids.join(" ")),
            4 => format!("[{}]", ids.join(",")),
            _ => ids.join(" "),
        });
    }
    if segments.is_empty() {
        segments.extend(a.as_path.iter().map(u32::to_string));
    }
    let mut path = Vec::new();
    let mut otc = None;
    for attr in &a.unknown {
        if attr.code == 35 && attr.value.len() == 4 {
            otc = Some(u32::from_be_bytes(
                attr.value.as_slice().try_into().unwrap(),
            ));
        }
        let mut value = json!({"typeCode":attr.code,"flags":attr.flags,"length":attr.value.len(),"rawValueHex":hex(&attr.value)});
        if let Some(tunnel) = attr.tunnel_encapsulation() {
            value["tunnelEncapsulation"] = json!(tunnel);
        }
        path.push(value);
    }
    if !a.extended_communities.is_empty() {
        let communities = a
            .extended_communities
            .iter()
            .map(|raw| {
                json!({
                    "formatted":netnexus_bgp_codec::route_target(raw).unwrap_or_else(||hex(raw)),
                    "rawValueHex":hex(raw),
                })
            })
            .collect::<Vec<_>>();
        path.push(json!({"typeCode":16,"rawValueHex":hex(&a.extended_communities.concat()),"extCommunities":communities}));
    }
    let communities = a
        .communities
        .iter()
        .map(|v| format!("{}:{}", v >> 16, v & 65535))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(" ");
    json!({"origin":a.origin.map(|v|match v {Origin::Igp=>0,Origin::Egp=>1,Origin::Incomplete=>2}),
        "asPath":segments.join(" "),"nextHop":a.next_hop,"med":a.med,"localPref":a.local_pref,
        "communities":communities,"largeCommunities":a.large_communities,"pathAttributes":path,"otc":otc,
        "atomicAggregate":a.atomic_aggregate,"aggregator":a.aggregator,"originatorId":a.originator_id,"clusterList":a.cluster_list})
}

fn applies(tlv: &Tlv, items: &[Tlv], index: usize) -> bool {
    let n = tlv.index.unwrap_or(0);
    if !tlv.group {
        return n == 0 || usize::from(n) == index;
    }
    items.iter().any(|group| {
        group.group
            && group.index == Some(n)
            && matches!(group.kind, 2 | 4)
            && group
                .value
                .as_chunks::<2>()
                .0
                .iter()
                .any(|v| usize::from(u16::from_be_bytes([v[0], v[1]]) & 32767) == index)
    })
}

pub(crate) fn record(
    nlri: &Nlri,
    attrs: &Value,
    tlvs: &[Tlv],
    index: usize,
    marking: u16,
) -> Value {
    let af = nlri.family;
    let mut route = attrs.clone();
    let raw = (!nlri.raw.is_empty()).then(|| hex(&nlri.raw));
    let display = nlri.display_prefix();
    let mut detail = if let Some(policy) = nlri.detail() {
        json!(policy)
    } else {
        json!({})
    };
    detail["rawNlri"] = json!(raw);
    detail["routeType"] = json!(nlri.route_type());
    let network = nlri.prefix.or_else(|| {
        display
            .parse::<IpNet>()
            .ok()
            .map(|n| (n.network(), n.prefix_len()))
    });
    route.as_object_mut().unwrap().extend(json!({
        "afi":af.afi,"safi":af.safi,"addrFamilyType":af.app_id(),"addrFamilyName":af.name(),
        "routeKey":key(nlri),"pathId":nlri.path_id.unwrap_or(0),"labels":nlri.labels,"displayPrefix":display,
        "ip":network.map(|(ip,_)|ip),"mask":network.map(|(_,mask)|mask),
        "rd":nlri.rd.as_ref().map(topo::rd).as_deref().unwrap_or("0:0"),"rdRaw":nlri.rd.map(|v|format!("raw:{}",hex(&v))),
        "rawNlri":raw,"routeType":nlri.route_type(),"nlriDetail":detail,"parseStatus":0,"lastSeenAt":now()
    }).as_object().unwrap().clone());
    for key in ["rd", "rdRaw", "ip", "mask", "dqpn", "dqpnBits", "routeType"] {
        if !detail[key].is_null() {
            route[key] = detail[key].clone();
        }
    }
    let mut vrfs = Vec::new();
    let mut status = None;
    let mut reason = None;
    let mut route_tlvs = Vec::new();
    let embedded = if tlvs.iter().any(|t| t.kind == 7 && t.enterprise.is_none()) {
        7
    } else {
        4
    };
    for item in tlvs
        .iter()
        .filter(|t| (t.kind != embedded || t.enterprise.is_some()) && applies(t, tlvs, index))
    {
        if item.kind == marking && item.value.len() >= 4 {
            let bits = u32::from_be_bytes(item.value[..4].try_into().unwrap());
            status = Some(status.unwrap_or(0) | bits);
            if item.value.len() >= 6 {
                reason = Some(u16::from_be_bytes([item.value[4], item.value[5]]));
            }
        }
        let mut tlv = topo::tlv_info(item);
        let name = match (embedded, item.kind) {
            (_, k) if k == marking => "Path Marking",
            (7, 5) | (4, 3) => {
                if let Some(text) = tlv["valueText"].as_str().filter(|s| !s.trim().is_empty()) {
                    vrfs.push(text.trim().to_owned());
                }
                "VRF/Table Name"
            }
            (7, 1) => "Sequence Number",
            (7, 2) => "Extended Flags",
            (7, 3) => "Timestamp",
            (7, 4) | (4, 2) => "Group",
            (7, 6) | (4, 1) => "Stateless Parsing",
            _ => "Unknown",
        };
        tlv["name"] = json!(name);
        route_tlvs.push(tlv);
    }
    if let Some(bits) = status {
        let labels = [
            "Invalid",
            "Best",
            "Nonselected",
            "Primary",
            "Backup",
            "Non-installed",
            "Best-external",
            "Add-Path",
            "Filtered in inbound policy",
            "Filtered in outbound policy",
            "Stale",
            "Suppressed",
        ];
        let names = labels
            .into_iter()
            .enumerate()
            .filter_map(|(i, label)| (bits & (1 << i) != 0).then_some(label))
            .collect::<Vec<_>>();
        route["pathStatusNames"] = json!(names);
        route["pathStatusText"] = json!(names.join(", "));
        route["pathStatusUnknownBits"] = json!(bits & !4095);
    }
    if !vrfs.is_empty() {
        vrfs.sort_unstable();
        vrfs.dedup();
        route["vrfTableNames"] = json!(vrfs);
    }
    route["pathStatus"] = json!(status);
    route["pathStatusReason"] = json!(reason);
    const REASONS: [&str; 11] = [
        "Invalid due to AS loop",
        "Invalid due to unresolvable nexthop",
        "Not preferred for local preference",
        "Not preferred for AS Path Length",
        "Not preferred for origin",
        "Not preferred for MED",
        "Not preferred for peer type",
        "Not preferred for IGP cost",
        "Not preferred for router ID",
        "Not preferred for peer address",
        "Not preferred for AIGP",
    ];
    let reason_text = reason.map(|code| {
        code.checked_sub(1)
            .and_then(|i| REASONS.get(usize::from(i)))
            .map_or_else(|| format!("Unknown(0x{code:04x})"), |name| name.to_string())
    });
    route["pathStatusReasonText"] = json!(reason_text);
    route["pathStatusReasonName"] = json!(reason_text);
    route["routeTlvCount"] = json!(route_tlvs.len());
    route["routeTlvs"] = Value::Array(route_tlvs);
    route
}

pub(crate) fn request(
    db: &Connection,
    client: &Value,
    method: &str,
    args: &[Value],
    emit: &Emit,
) -> Result<Value> {
    let arg = |i: usize| args.get(i).unwrap_or(&Value::Null);
    let src = client["sourceId"].as_str().context("缺少源标识")?;
    let instance = method.contains("Instance");
    let selector = arg(1);
    let owner = selector["persistentOwnerKey"]
        .as_str()
        .or_else(|| selector["ownerKey"].as_str());
    let scope = selector["persistentScopeId"]
        .as_str()
        .or_else(|| selector["scopeId"].as_str());
    ensure!(owner.is_some() || scope.is_some(), "缺少 BMP 所有者标识");
    let af = if instance {
        number(&selector["addrFamilyType"])
    } else {
        Some(number(arg(2)).context("无效的 AF")?)
    };
    let rib = if instance {
        0
    } else {
        number(arg(3))
            .filter(|v| matches!(v, 1 | 2 | 4 | 5))
            .context("无效的 RIB")?
    };
    // Always include the authenticated source. A supplied scope ID is only a further restriction.
    let row = db
        .query_row(
            "SELECT id,active,stale FROM scopes WHERE src=?1 AND rib=?2 AND (?3 IS NULL OR af=?3)
        AND (?4 IS NULL OR owner=?4) AND (?5 IS NULL OR id=?5)",
            params![src, rib, af, owner, scope],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, u64>(1)?,
                    r.get::<_, u64>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((scope, active, stale)) = row else {
        ensure!(!method.starts_with("purge"), "找不到路由范围");
        return Ok(if method.ends_with("Detail") {
            Value::Null
        } else {
            json!({"list":[],"total":0,"summary":topo::summary(0,0)})
        });
    };
    if method.starts_with("purge") {
        let deleted = crate::refresh::purge(db, &scope)?;
        topo::changed(db, emit, client, &scope, 0, deleted)?;
        invalidate(emit);
        return Ok(json!({"deleted":deleted}));
    }
    let i = if instance { 2 } else { 4 };
    if method.ends_with("Detail") {
        let key = arg(i)
            .as_str()
            .filter(|v| !v.is_empty())
            .context("缺少路由键")?;
        let mut data = page(db, &json!({"scopeId":scope,"routeKey":key,"pageSize":1}))?;
        return Ok(data["list"]
            .as_array_mut()
            .and_then(Vec::pop)
            .unwrap_or(Value::Null));
    }
    let mut data = page(
        db,
        &json!({"scopeId":scope,"page":arg(i),"pageSize":arg(i+1),
        "routeState":arg(i+2).as_str().unwrap_or("active"),"prefixFilter":arg(i+3)}),
    )?;
    data["summary"] = topo::summary(active, stale);
    Ok(data)
}

pub(crate) fn state(query: &Value) -> Result<&str> {
    let state = query["routeState"].as_str().unwrap_or("all");
    ensure!(
        matches!(state, "all" | "active" | "stale"),
        "无效的路由状态"
    );
    Ok(state)
}

struct Filter {
    sql: String,
    values: Vec<String>,
}

impl Filter {
    fn new(query: &Value) -> Result<Self> {
        let mut sql = String::from(
            " FROM routes r JOIN scopes s ON s.id=r.scope
              JOIN epochs e ON e.scope=s.id JOIN clients c ON c.src=s.src
              JOIN owners o ON o.src=s.src AND o.owner=s.owner WHERE 1",
        );
        let mut values = Vec::new();
        for (name, column) in [
            ("sourceId", "s.src"),
            ("scopeId", "s.id"),
            ("scopeState", "e.state"),
            ("ownerKey", "s.owner"),
            ("afi", "s.afi"),
            ("safi", "s.safi"),
            ("routeId", "r.id"),
            ("routeKey", "r.key"),
            ("legacyRouteKey", "r.key"),
            ("ribType", "s.rib"),
            ("prefixLength", "json_extract(r.data,'$.mask')"),
            ("rd", "json_extract(r.data,'$.rd')"),
            ("prefixExact", "json_extract(r.data,'$.ip')"),
            ("connectionId", "json_extract(c.data,'$.connectionId')"),
        ] {
            let value = &query[name];
            if value.is_null() || value == "" {
                continue;
            }
            let value = if value == "loc-rib" && name == "ribType" {
                "0".to_owned()
            } else if let Some(s) = value.as_str() {
                s.to_owned()
            } else {
                value.to_string()
            };
            sql.push_str(&format!(
                " AND {column}={}",
                if name == "prefixLength" {
                    "CAST(? AS INTEGER)"
                } else {
                    "?"
                }
            ));
            values.push(value);
        }
        if let Some(kind) = query["scopeKind"].as_str() {
            sql.push_str(if kind == "loc-rib" {
                " AND s.rib=0"
            } else {
                " AND s.rib<>0"
            });
        }
        match state(query)? {
            "active" => sql.push_str(" AND r.staleAt IS NULL"),
            "stale" => sql.push_str(" AND r.staleAt IS NOT NULL"),
            _ => {}
        }
        let prefix = query["prefixFilter"].as_str().unwrap_or("").trim();
        if let Ok(net) = prefix.parse::<IpNet>() {
            sql.push_str(" AND r.prefix=?");
            values.push(net.trunc().to_string());
        } else if let Ok(ip) = prefix.parse::<IpAddr>() {
            sql.push_str(" AND json_extract(r.data,'$.ip')=?");
            values.push(ip.to_string());
        } else if !prefix.is_empty() {
            sql.push_str(" AND instr(lower(r.prefix||' '||r.key),lower(?))>0");
            values.push(prefix.to_owned());
        }
        if let Some(starts) = query["prefix"].as_str() {
            sql.push_str(" AND instr(r.prefix,?)=1");
            values.push(starts.to_owned());
        }
        if let Some(cidrs) = query["prefixCidrs"].as_array().filter(|a| !a.is_empty()) {
            ensure!(cidrs.len() <= 256, "前缀过多");
            sql.push_str(" AND r.prefix IN (SELECT value FROM json_each(?))");
            values.push(json!(cidrs).to_string());
        }
        if let Some(text) = query["routeIdentityText"].as_str() {
            sql.push_str(" AND instr(lower(r.prefix||' '||r.key||' '||json_extract(r.data,'$.rd')),lower(?))>0");
            values.push(text.to_owned());
        }
        Ok(Self { sql, values })
    }
}

fn row_data(row: &Row<'_>) -> Result<Value> {
    let mut data: Value = serde_json::from_str(&row.get::<_, String>(0)?)?;
    let stale: Option<String> = row.get(1)?;
    let id = row.get::<_, i64>(3)?.to_string();
    let src: String = row.get(4)?;
    let owner: String = row.get(5)?;
    let scope: String = row.get(6)?;
    let rib: u8 = row.get(7)?;
    let epoch: u64 = row.get(8)?;
    data["currentEpoch"] = json!(epoch);
    data["ribEpoch"] = json!(epoch);
    data["eorEpoch"] = json!(row.get::<_, Option<u64>>(9)?);
    data["scopeState"] = json!(row.get::<_, String>(10)?);
    data["scopeStaleReason"] = json!(row.get::<_, Option<String>>(11)?);
    if stale.is_some() {
        data["staleEpoch"] = json!(epoch);
    }
    data.as_object_mut().context("路由数据无效")?.extend(json!({
        "routeState":if stale.is_some(){"stale"}else{"active"},"staleAt":stale,"staleReason":row.get::<_,Option<String>>(2)?,
        "routeId":id,"persistentRouteId":id,"sourceId":src,"persistentSourceId":src,"ownerKey":owner,"persistentOwnerKey":owner,
        "scopeId":scope,"persistentScopeId":scope,"ribType":topo::rib_value(rib),"scopeKind":if rib==0{"loc-rib"}else{"peer"}
    }).as_object().unwrap().clone());
    Ok(data)
}

const SELECT: &str =
    "SELECT r.data,r.staleAt,r.reason,r.id,s.src,s.owner,s.id,s.rib,e.epoch,e.eor,e.state,e.reason";

pub(crate) fn page(db: &Connection, query: &Value) -> Result<Value> {
    let p = number(&query["page"]).unwrap_or(1).clamp(1, 1_000_000_000);
    let size = number(&query["pageSize"]).unwrap_or(25).clamp(1, 2000);
    let filter = Filter::new(query)?;
    let total: u64 = db.query_row(
        &format!("SELECT count(*){}", filter.sql),
        params_from_iter(&filter.values),
        |r| r.get(0),
    )?;
    let mut stmt = db.prepare(&format!(
        "{SELECT}{} ORDER BY r.id LIMIT {size} OFFSET {}",
        filter.sql,
        (p - 1) * size
    ))?;
    let mut rows = stmt.query(params_from_iter(&filter.values))?;
    let mut list = Vec::new();
    while let Some(row) = rows.next()? {
        list.push(row_data(row)?);
    }
    Ok(json!({"list":list,"total":total,"page":p,"pageSize":size,"hasMore":total>p*size}))
}

// Ordered streaming keeps the assurance engine bounded to a single NLRI group.
pub(crate) fn scan(
    db: &Connection,
    query: &Value,
    ordered: bool,
    mut visit: impl FnMut(Value, Value, Value) -> Result<bool>,
) -> Result<()> {
    let filter = Filter::new(query)?;
    let order = if ordered {
        "s.src,s.afi,s.safi,r.prefix,substr(r.key,instr(r.key,'|')+1),
         COALESCE(json_extract(r.data,'$.vrfTableNames'), json_extract(o.data,'$.vrfTableNames')),r.id"
    } else {
        "json_extract(r.data,'$.mask') DESC,r.id"
    };
    let mut stmt = db.prepare(&format!(
        "{SELECT},c.data,o.data{} ORDER BY {order}",
        filter.sql
    ))?;
    let mut rows = stmt.query(params_from_iter(&filter.values))?;
    while let Some(row) = rows.next()? {
        let route = row_data(row)?;
        let mut client: Value = serde_json::from_str(&row.get::<_, String>(12)?)?;
        let mut peer: Value = serde_json::from_str(&row.get::<_, String>(13)?)?;
        client
            .as_object_mut()
            .context("无效的客户端数据")?
            .retain(|k, _| !matches!(k.as_str(), "rawTlvs" | "terminationTlvs"));
        peer.as_object_mut()
            .context("无效的监控对等体")?
            .retain(|k, _| {
                matches!(
                    k.as_str(),
                    "sessionIp"
                        | "sessionAs"
                        | "sessionRd"
                        | "sessionRdRaw"
                        | "sessionType"
                        | "sessionRouterId"
                        | "instanceIp"
                        | "instanceAs"
                        | "instanceRd"
                        | "instanceRdRaw"
                        | "instanceType"
                        | "instanceRouterId"
                        | "vrfTableNames"
                )
            });
        if route["vrfTableNames"].is_array() {
            peer["vrfTableNames"] = route["vrfTableNames"].clone();
        }
        if !visit(route, client, peer)? {
            break;
        }
    }
    Ok(())
}
