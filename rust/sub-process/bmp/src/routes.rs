use crate::{
    catalog::SourceFile,
    number,
    store::invalidate,
    topology::{self as topo, hex, rib_type},
    Emit,
};
use anyhow::{ensure, Context, Result};
use ipnet::IpNet;
use netnexus_bgp_codec::{attr, Attributes, Nlri};
use netnexus_bmp_codec::{
    tlv_type as tlv, Tlv, COMMON_TLV_INDEX, PATH_REASON_LEN, PATH_STATUS_LEN, TLV_INDEX_LEN,
};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row};
use serde_json::{json, Value};
use std::net::IpAddr;

const PAGE_LIMIT: u64 = 1_000_000_000;
const DEFAULT_PAGE_SIZE: u64 = 20;
const MAX_PAGE_SIZE: u64 = 10_000;
const MANAGEMENT_PAGE_SIZE: u64 = 25;
const MAX_MANAGEMENT_PAGE_SIZE: u64 = 2_000;
const MAX_CIDRS: usize = 256;

// Stored in routes.flags independently of the peer header flags.
pub(crate) mod route_flags {
    pub const ADD_PATH: u8 = 0x01;
    pub const INFERRED_ADD_PATH: u8 = 0x02;
}

pub(crate) mod parse_status {
    pub const OK: u64 = 0;
    pub const WARNING: u64 = 1;
    pub const ERROR: u64 = 2;
}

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
    let mut path = Vec::new();
    let mut otc = None;
    for attr in &a.unknown {
        if attr.code == attr::OTC && attr.value.len() == size_of::<u32>() {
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
        path.push(json!({"typeCode":attr::EXTENDED_COMMUNITIES,"rawValueHex":hex(&a.extended_communities.concat()),"extCommunities":communities}));
    }
    let communities = a
        .communities
        .iter()
        .map(|v| format!("{}:{}", v >> u16::BITS, v & u32::from(u16::MAX)))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(" ");
    let next_hop = a.next_hop.map(|hop| match a.link_local {
        Some(local) => format!("{hop}, {local}"),
        None => hop.to_string(),
    });
    json!({"origin":a.origin.map(|v| v as u8),
        "asPath":netnexus_bgp_codec::summary::as_path(a).to_string(),"nextHop":next_hop,"med":a.med,"localPref":a.local_pref,
        "communities":communities,"largeCommunities":a.large_communities,"pathAttributes":path,"otc":otc,
        "atomicAggregate":a.atomic_aggregate,"aggregator":a.aggregator,"originatorId":a.originator_id,"clusterList":a.cluster_list})
}

fn applies(tlv: &Tlv, items: &[Tlv], index: usize, group_kind: u16) -> bool {
    let n = tlv.index.unwrap_or(COMMON_TLV_INDEX);
    if !tlv.group {
        return n == COMMON_TLV_INDEX || usize::from(n) == index;
    }
    items.iter().any(|group| {
        group.group
            && group.index == Some(n)
            && group.enterprise.is_none()
            && group.kind == group_kind
            && group
                .value
                .as_chunks::<TLV_INDEX_LEN>()
                .0
                .iter()
                .any(|v| usize::from(u16::from_be_bytes([v[0], v[1]]) & topo::INDEX_MASK) == index)
    })
}

fn record(nlri: &Nlri, attrs: &Value, seen: &str) -> Value {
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
        "rawNlri":raw,"routeType":nlri.route_type(),"nlriDetail":detail,"parseStatus":parse_status::OK,"lastSeenAt":seen
    }).as_object().unwrap().clone());
    for key in ["rd", "rdRaw", "ip", "mask", "dqpn", "dqpnBits", "routeType"] {
        if !detail[key].is_null() {
            route[key] = detail[key].clone();
        }
    }
    route
}

// Opaque NLRIs can override IP, mask and RD in their decoded policy detail.
// Use exactly the same projection for filtering as for the public response.
pub(crate) fn opaque_fields(nlri: &Nlri) -> Value {
    record(nlri, &json!({}), "")
}

pub(crate) fn annotations(tlvs: &[Tlv], index: usize, marking: u16) -> Value {
    let mut route = json!({});
    let mut vrfs = Vec::new();
    let mut status = None;
    let mut reason = None;
    let mut route_tlvs = Vec::new();
    let embedded = if tlvs
        .iter()
        .any(|t| t.kind == tlv::BGP_MESSAGE && t.enterprise.is_none())
    {
        tlv::BGP_MESSAGE
    } else {
        tlv::LEGACY_BGP_MESSAGE
    };
    let modern = embedded == tlv::BGP_MESSAGE;
    let group_kind = if modern {
        tlv::GROUP
    } else {
        tlv::LEGACY_GROUP
    };
    let vrf_type = if modern {
        tlv::VRF_NAME
    } else {
        tlv::LEGACY_VRF_NAME
    };
    for item in tlvs.iter().filter(|t| {
        (t.kind != embedded || t.enterprise.is_some()) && applies(t, tlvs, index, group_kind)
    }) {
        let mut tlv = topo::tlv_info(item);
        if item.group || item.index.is_some_and(|v| v != COMMON_TLV_INDEX) {
            tlv["appliedNlriIndex"] = json!(index);
        }
        if item.enterprise.is_some() {
            tlv.as_object_mut().unwrap().remove("valueText");
            route_tlvs.push(tlv);
            continue;
        }
        if modern {
            topo::common_fields(item, &mut tlv);
        }
        let vrf = item.kind == vrf_type && topo::is_table_name(item);
        let path_marking = item.kind == marking
            && !vrf
            && (item.value.len() == PATH_STATUS_LEN
                || item.value.len() == PATH_STATUS_LEN + PATH_REASON_LEN);
        if path_marking {
            let bits = u32::from_be_bytes(item.value[..PATH_STATUS_LEN].try_into().unwrap());
            status = Some(status.unwrap_or(0) | bits);
            if let Some(value) = item.value[PATH_STATUS_LEN..].first_chunk::<PATH_REASON_LEN>() {
                reason = Some(u16::from_be_bytes(*value));
            }
        }
        let name = match (embedded, item.kind) {
            _ if path_marking => "Path Marking",
            (tlv::BGP_MESSAGE, tlv::VRF_NAME) | (tlv::LEGACY_BGP_MESSAGE, tlv::LEGACY_VRF_NAME) => {
                if let Some(text) = tlv["valueText"]
                    .as_str()
                    .filter(|s| vrf && !s.trim().is_empty())
                {
                    vrfs.push(text.trim().to_owned());
                    tlv["value"] = json!(text);
                }
                "VRF/Table Name"
            }
            (tlv::BGP_MESSAGE, tlv::SEQUENCE_NUMBER) => "Sequence Number",
            (tlv::BGP_MESSAGE, tlv::EXTENDED_FLAGS) => "Extended Flags",
            (tlv::BGP_MESSAGE, tlv::TIMESTAMP) => "Timestamp",
            (tlv::BGP_MESSAGE, tlv::GROUP) | (tlv::LEGACY_BGP_MESSAGE, tlv::LEGACY_GROUP) => {
                "Group"
            }
            (tlv::BGP_MESSAGE, tlv::STATELESS_PARSING)
            | (tlv::LEGACY_BGP_MESSAGE, tlv::LEGACY_STATELESS_PARSING) => "Stateless Parsing",
            _ => "Unknown",
        };
        tlv["name"] = json!(name);
        route_tlvs.push(tlv);
    }
    if let Some(bits) = status {
        let labels = netnexus_bmp_codec::PATH_STATUS_NAMES;
        let names = labels
            .into_iter()
            .enumerate()
            .filter_map(|(i, label)| (bits & (1 << i) != 0).then_some(label))
            .collect::<Vec<_>>();
        let unknown = bits & !((1u32 << labels.len()) - 1);
        let mut text = names.join(", ");
        if unknown != 0 {
            if !text.is_empty() {
                text.push_str(", ");
            }
            text.push_str(&format!("Unknown(0x{unknown:08x})"));
        } else if text.is_empty() {
            text.push_str("None");
        }
        route["pathStatusNames"] = json!(names);
        route["pathStatusText"] = json!(text);
        route["pathStatusUnknownBits"] = json!(unknown);
    }
    if !vrfs.is_empty() {
        vrfs.sort_unstable();
        vrfs.dedup();
        route["vrfTableNames"] = json!(vrfs);
    }
    route["pathStatus"] = json!(status);
    route["pathStatusReason"] = json!(reason);
    let reason_text = reason.map(netnexus_bmp_codec::path_reason);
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
    // Peer requests carry explicit AF and RIB arguments after the owner.
    // Instance requests encode both in the owner selector.
    const OWNER: usize = 1;
    const FAMILY: usize = OWNER + 1;
    const RIB: usize = FAMILY + 1;
    let arg = |i: usize| args.get(i).unwrap_or(&Value::Null);
    let src = client["sourceId"].as_str().context("缺少源标识")?;
    let instance = method.contains("Instance");
    let selector = arg(OWNER);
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
        Some(number(arg(FAMILY)).context("无效的 AF")?)
    };
    let rib = if instance {
        rib_type::LOCAL
    } else {
        number(arg(RIB))
            .and_then(|n| u8::try_from(n).ok())
            .filter(|&v| {
                matches!(
                    v,
                    rib_type::PRE_IN | rib_type::POST_IN | rib_type::PRE_OUT | rib_type::POST_OUT
                )
            })
            .context("无效的 RIB")?
    };
    // Always include the authenticated source. A supplied scope ID is only a further restriction.
    let row = db
        .query_row(
            "SELECT id,active,stale FROM scopes WHERE src=?1 AND rib=?2 AND (?3 IS NULL OR af=?3)
        AND (?4 IS NULL OR owner=?4) AND (?5 IS NULL OR id=?5)",
            params![src, rib, af, owner, scope],
            |r| <(String, u64, u64)>::try_from(r),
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
        let tx = db.unchecked_transaction()?;
        let deleted = crate::refresh::purge(&tx, &scope)?;
        crate::refresh::collect(&tx)?;
        tx.commit()?;
        tracing::info!(source = src, %scope, deleted, "BMP 已手动清理陈旧路由");
        topo::changed(
            db,
            emit,
            client,
            &scope,
            topo::route_update::DELETE,
            deleted,
        )?;
        invalidate(emit);
        return Ok(json!({"deleted":deleted}));
    }
    let first_query_arg = if instance { OWNER + 1 } else { RIB + 1 };
    if method.ends_with("Detail") {
        let key = arg(first_query_arg)
            .as_str()
            .filter(|v| !v.is_empty())
            .context("缺少路由键")?;
        let mut data = page(db, &json!({"scopeId":scope,"routeKey":key,"pageSize":1}))?;
        return Ok(data["list"]
            .as_array_mut()
            .and_then(Vec::pop)
            .unwrap_or(Value::Null));
    }
    let mut query = args.iter().skip(first_query_arg);
    let mut data = page(
        db,
        &json!({
            "scopeId": scope,
            "page": query.next(),
            "pageSize": query.next(),
            "routeState": query.next().and_then(Value::as_str).unwrap_or("active"),
            "prefixFilter": query.next()
        }),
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

struct Filter<'a> {
    scope_sql: String,
    route_sql: String,
    scope_params: usize,
    state: &'a str,
    values: Vec<String>,
}

impl<'a> Filter<'a> {
    fn new(query: &'a Value) -> Result<Self> {
        let mut scope_sql = String::new();
        let mut values = Vec::new();
        let value = |name: &str| {
            let v = &query[name];
            if v.is_null() || v == "" {
                None
            } else if v == "loc-rib" && name == "ribType" {
                Some("0".to_owned())
            } else {
                Some(v.as_str().map_or_else(|| v.to_string(), str::to_owned))
            }
        };
        for (name, column) in [
            ("sourceId", "s.src"),
            ("scopeId", "s.id"),
            ("scopeState", "e.state"),
            ("ownerKey", "s.owner"),
            ("afi", "s.afi"),
            ("safi", "s.safi"),
            ("ribType", "s.rib"),
            ("connectionId", "json_extract(c.data,'$.connectionId')"),
        ] {
            if let Some(v) = value(name) {
                scope_sql.push_str(&format!(" AND {column}=?"));
                values.push(v);
            }
        }
        if let Some(kind) = query["scopeKind"].as_str() {
            scope_sql.push_str(if kind == "loc-rib" {
                " AND s.rib=0"
            } else {
                " AND s.rib<>0"
            });
        }
        let scope_params = values.len();
        let mut sql = String::new();
        for (name, column) in [
            ("routeId", "r.id"),
            ("routeKey", "r.key"),
            ("legacyRouteKey", "r.key"),
            ("prefixLength", "r.mask"),
            ("rd", "r.rd"),
            ("prefixExact", "r.ip"),
            ("qpDisplayPrefix", "r.prefix"),
        ] {
            if let Some(v) = value(name) {
                sql.push_str(&format!(" AND {column}=?"));
                values.push(v);
            }
        }
        let prefix = query["prefixFilter"].as_str().unwrap_or("").trim();
        if let Ok(net) = prefix.parse::<IpNet>() {
            sql.push_str(" AND r.prefix=?");
            values.push(net.trunc().to_string());
        } else if let Ok(ip) = prefix.parse::<IpAddr>() {
            sql.push_str(" AND r.ip=?");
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
            ensure!(cidrs.len() <= MAX_CIDRS, "前缀过多");
            // A QP display prefix also contains its DQPN. The covering
            // lookup still needs the normalized IP and mask for those rows.
            sql.push_str(&format!(" AND (r.prefix IN (SELECT value FROM json_each(?))
                OR (r.scope IN (SELECT seq FROM scopes WHERE safi={}) AND r.ip||'/'||r.mask IN (SELECT value FROM json_each(?))))", netnexus_bgp_codec::safi::QP));
            let prefixes = json!(cidrs).to_string();
            values.extend([prefixes.clone(), prefixes]);
        }
        if let Some(text) = query["routeIdentityText"].as_str() {
            sql.push_str(
                " AND instr(lower(r.prefix||' '||r.key||' '||coalesce(r.rd,'')),lower(?))>0",
            );
            values.push(text.to_owned());
        }
        let state = state(query)?;
        Ok(Self {
            scope_sql,
            route_sql: sql,
            scope_params,
            state,
            values,
        })
    }

    fn generation(&self, current: &str) -> String {
        match self.state {
            "active" => format!(" AND r.generation={current}"),
            "stale" => format!(" AND r.generation<{current}"),
            _ => String::new(),
        }
    }

    // Resolve scope predicates before paging. A single RIB can use the
    // covering (scope,generation,id) or (scope,id) index without any joins.
    fn candidates(
        &self,
        db: &Connection,
        include_total: bool,
    ) -> Result<(String, &[String], Option<u64>)> {
        let count = match self.state {
            "active" => "s.active",
            "stale" => "s.stale",
            _ => "s.active+s.stale",
        };
        let (first, last, generation, sum): (Option<i64>, Option<i64>, Option<i64>, u64) = db
            .query_row(
                &format!(
                    "SELECT min(s.seq),max(s.seq),max(s.generation),coalesce(sum({count}),0)
                      FROM scopes s {SCOPE_JOINS} WHERE 1{}",
                    self.scope_sql
                ),
                params_from_iter(&self.values[..self.scope_params]),
                |r| r.try_into(),
            )?;
        if sum == 0 {
            return Ok((
                " FROM routes r WHERE 0".into(),
                &[],
                include_total.then_some(0),
            ));
        }
        let (sql, values) = if first == last {
            let seq = first.context("缺少路由范围")?;
            let current = generation.context("缺少路由代次")?;
            // A single historical generation is common after a disconnect.
            // Equality keeps ID order in routes_scope and avoids sorting the RIB.
            let historical: Option<i64> = if self.state == "stale" {
                db.query_row(
                    "SELECT generation FROM history WHERE scope=? AND generation<? AND remaining=?",
                    params![seq, current, sum],
                    |r| r.get(0),
                )
                .optional()?
            } else {
                None
            };
            let generation = match historical {
                Some(previous) => format!(" AND r.generation={previous}"),
                None => self.generation(&current.to_string()),
            };
            (
                format!(
                    " FROM routes r WHERE r.scope={seq}{generation}{}",
                    self.route_sql
                ),
                &self.values[self.scope_params..],
            )
        } else {
            let joins = if self.scope_sql.is_empty() {
                if self.state == "all" {
                    String::new()
                } else {
                    " JOIN scopes s ON s.seq=r.scope".to_owned()
                }
            } else {
                format!(" JOIN scopes s ON s.seq=r.scope {SCOPE_JOINS}")
            };
            (
                format!(
                    " FROM routes r{joins} WHERE 1{}{}{}",
                    self.scope_sql,
                    self.generation("s.generation"),
                    self.route_sql
                ),
                self.values.as_slice(),
            )
        };
        let total = if !include_total {
            None
        } else if self.route_sql.is_empty() {
            Some(sum)
        } else {
            Some(db.query_row(
                &format!("SELECT count(*){sql}"),
                params_from_iter(values),
                |r| r.get(0),
            )?)
        };
        Ok((sql, values, total))
    }
}

struct Decoder<'a> {
    attributes: netnexus_route_storage::Reader<'a, Attributes>,
    annotations: netnexus_route_storage::Reader<'a, Value>,
    projected: Option<(i64, Value)>,
}

impl<'a> Decoder<'a> {
    fn new(db: &'a Connection) -> Result<Self> {
        use netnexus_route_storage::{Dictionary, Reader};
        Ok(Self {
            attributes: Reader::new(db, Dictionary::Attributes)?,
            annotations: Reader::new(db, Dictionary::Annotations)?,
            projected: None,
        })
    }

    fn row_data(&mut self, row: &Row<'_>) -> Result<Value> {
        let family = netnexus_bgp_codec::AddressFamily {
            afi: row.get(column::AFI)?,
            safi: row.get(column::SAFI)?,
        };
        let flags: u8 = row.get(column::FLAGS)?;
        let nlri = netnexus_route_storage::decode(
            row.get_ref(column::NLRI)?.as_blob()?,
            family,
            flags & route_flags::ADD_PATH != 0,
        )?;
        let seen = chrono::DateTime::from_timestamp_millis(row.get(column::SEEN)?)
            .context("无效的路由时间")?
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let attr = row.get(column::ATTRIBUTES)?;
        if self
            .projected
            .as_ref()
            .is_none_or(|(previous, _)| *previous != attr)
        {
            self.projected = Some((attr, attributes(self.attributes.get(attr)?)));
        }
        let mut data = record(
            &nlri,
            &self.projected.as_ref().context("路由属性缺失")?.1,
            &seen,
        );
        let meta = self
            .annotations
            .get(row.get(column::ANNOTATIONS)?)?
            .as_object()
            .context("无效的路由注解")?;
        data.as_object_mut()
            .context("路由数据无效")?
            .extend(meta.clone());
        if flags & route_flags::INFERRED_ADD_PATH != 0 {
            data["parseStatus"] = json!(parse_status::WARNING);
            data["parseWarnings"] = json!(["Add-Path inferred from Path Marking"]);
        }
        let stale: Option<String> = row.get(column::STALE_AT)?;
        let is_stale: bool = row.get(column::IS_STALE)?;
        ensure!(is_stale == stale.is_some(), "路由代次与陈旧记录不一致");
        let id = row.get::<_, i64>(column::ROUTE_ID)?.to_string();
        let src: String = row.get(column::SOURCE)?;
        let owner: String = row.get(column::OWNER)?;
        let scope: String = row.get(column::SCOPE)?;
        let rib: u8 = row.get(column::RIB)?;
        let epoch: u64 = row.get(column::EPOCH)?;
        data["currentEpoch"] = json!(epoch);
        data["ribEpoch"] = json!(epoch);
        data["eorEpoch"] = json!(row.get::<_, Option<u64>>(column::EOR_EPOCH)?);
        data["scopeState"] = json!(row.get::<_, String>(column::SCOPE_STATE)?);
        data["scopeStaleReason"] = json!(row.get::<_, Option<String>>(column::SCOPE_REASON)?);
        if is_stale {
            data["staleEpoch"] = json!(epoch);
        }
        data.as_object_mut().context("路由数据无效")?.extend(json!({
        "routeState":if is_stale{"stale"}else{"active"},"staleAt":stale,"staleReason":row.get::<_,Option<String>>(column::STALE_REASON)?,
        "routeId":id,"persistentRouteId":id,"sourceId":src,"persistentSourceId":src,"ownerKey":owner,"persistentOwnerKey":owner,
        "scopeId":scope,"persistentScopeId":scope,"ribType":topo::rib_value(rib),"scopeKind":if rib==topo::rib_type::LOCAL{"loc-rib"}else{"peer"}
    }).as_object().unwrap().clone());
        Ok(data)
    }
}

// Common projection used by every route view. Optional metadata follows it.
mod column {
    pub(super) const NLRI: usize = 0;
    pub(super) const STALE_AT: usize = 1;
    pub(super) const STALE_REASON: usize = 2;
    pub(super) const ROUTE_ID: usize = 3;
    pub(super) const SOURCE: usize = 4;
    pub(super) const OWNER: usize = 5;
    pub(super) const SCOPE: usize = 6;
    pub(super) const RIB: usize = 7;
    pub(super) const EPOCH: usize = 8;
    pub(super) const EOR_EPOCH: usize = 9;
    pub(super) const SCOPE_STATE: usize = 10;
    pub(super) const SCOPE_REASON: usize = 11;
    pub(super) const AFI: usize = 12;
    pub(super) const SAFI: usize = 13;
    pub(super) const FLAGS: usize = 14;
    pub(super) const SEEN: usize = 15;
    pub(super) const ATTRIBUTES: usize = 16;
    pub(super) const ANNOTATIONS: usize = 17;
    pub(super) const IS_STALE: usize = 18;
    pub(super) const NEXT: usize = IS_STALE + 1;
}
const SELECT: &str = "SELECT r.nlri,h.staleAt,h.reason,r.id,s.src,s.owner,s.id,s.rib,
    e.epoch,e.eor,e.state,e.reason,s.afi,s.safi,r.flags,r.seen,r.attr,r.meta,r.generation<s.generation";
const SCOPE_JOINS: &str = "JOIN epochs e ON e.scope=s.id JOIN clients c ON c.src=s.src";
const DETAIL_JOINS: &str = "JOIN owners o ON o.src=s.src AND o.owner=s.owner
    LEFT JOIN history h ON h.scope=r.scope AND h.generation=r.generation";

#[derive(Clone, Copy)]
pub(crate) enum View {
    Management,
    Live,
    Detail,
    Persisted,
}

pub(crate) fn page(db: &Connection, query: &Value) -> Result<Value> {
    read_page(db, query, View::Management)
}

pub(crate) mod public_column {
    pub const SOURCE: usize = super::column::NEXT;
    pub const PEER: usize = SOURCE + 1;
    pub const CONNECTION: usize = PEER + 1;
}
const PUBLIC_METADATA: &str = ",
    json_object('localIp',json_extract(c.data,'$.localIp'),'localPort',json_extract(c.data,'$.localPort'),
                'remoteIp',json_extract(c.data,'$.remoteIp'),'remotePort',json_extract(c.data,'$.remotePort'),
                'sysName',json_extract(c.data,'$.sysName'),'sysDesc',json_extract(c.data,'$.sysDesc'),
                'bgpInstanceName',json_extract(c.data,'$.bgpInstanceName')) AS public_source,
    json_object('type',coalesce(json_extract(o.data,'$.sessionType'),json_extract(o.data,'$.instanceType')),
                'rd',coalesce(json_extract(o.data,'$.sessionRd'),json_extract(o.data,'$.instanceRd')),
                'rdRaw',coalesce(json_extract(o.data,'$.sessionRdRaw'),json_extract(o.data,'$.instanceRdRaw')),
                'ip',coalesce(json_extract(o.data,'$.sessionIp'),json_extract(o.data,'$.instanceIp')),
                'as',coalesce(json_extract(o.data,'$.sessionAs'),json_extract(o.data,'$.instanceAs')),
                'vrf',json_extract(o.data,'$.vrfTableNames[0]')) AS public_peer,
    json_extract(c.data,'$.connectionId') AS public_connection";

pub(crate) fn page_many(dbs: &[SourceFile], query: &Value) -> Result<Value> {
    read_page_many(dbs, query, View::Management)
}

pub(crate) fn read_page(db: &Connection, query: &Value, view: View) -> Result<Value> {
    read_pages(std::iter::once(Ok(db)), query, view)
}

// The caller orders source files by disjoint route ID ranges.
// A global page can therefore be assembled in one pass, decoding only its rows.
pub(crate) fn read_page_many(dbs: &[SourceFile], query: &Value, view: View) -> Result<Value> {
    read_pages(dbs.iter().map(SourceFile::snapshot), query, view)
}

fn read_pages<C: std::borrow::Borrow<Connection>>(
    dbs: impl ExactSizeIterator<Item = Result<C>>,
    query: &Value,
    view: View,
) -> Result<Value> {
    let p = number(&query["page"]).unwrap_or(1).clamp(1, PAGE_LIMIT);
    let size = if matches!(view, View::Management) {
        number(&query["pageSize"])
            .unwrap_or(MANAGEMENT_PAGE_SIZE)
            .clamp(1, MAX_MANAGEMENT_PAGE_SIZE)
    } else {
        number(&query["pageSize"])
            .unwrap_or(DEFAULT_PAGE_SIZE)
            .clamp(1, MAX_PAGE_SIZE)
    };
    let mut filter = Filter::new(query)?;
    let persisted = matches!(view, View::Persisted);
    if persisted {
        for (field, op) in [("fromMs", ">="), ("toMs", "<=")] {
            if let Some(time) = number(&query[field]) {
                filter
                    .route_sql
                    .push_str(&format!(" AND r.seen{op}CAST(? AS INTEGER)"));
                filter.values.push(time.to_string());
            }
        }
    }
    let cursor_enabled = persisted || matches!(view, View::Management);
    let cursor = if cursor_enabled {
        query["cursor"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| {
                s.strip_prefix("routes-v1:")
                    .and_then(|s| s.parse::<i64>().ok())
                    .filter(|id| *id > 0)
                    .context("无效的 BMP 路由游标")
            })
            .transpose()?
    } else {
        None
    };
    let want_total = !cursor_enabled || query["includeTotal"] != false;
    let mut total = want_total.then_some(0u64);
    let mut offset = if cursor.is_some() { 0 } else { (p - 1) * size };
    let mut list = Vec::new();
    let mut more = false;
    let multiple = dbs.len() > 1;
    for snapshot in dbs {
        if more && !want_total {
            break;
        }
        let snapshot = snapshot?;
        let db = snapshot.borrow();
        // Count before applying a cursor. For offset-only requests, regions
        // preceding a deep page still need counts to locate its first row.
        let need_count = want_total || (offset > 0 && multiple);
        let (mut candidates, values, count) = filter.candidates(db, need_count)?;
        if let Some(n) = count {
            if let Some(sum) = &mut total {
                *sum += n;
            }
            if more || offset >= n {
                offset = offset.saturating_sub(n);
                continue;
            }
            // If the last row filled the page exactly, the first nonempty
            // source after it proves there is another page.
            if list.len() as u64 == size {
                more = true;
                continue;
            }
        }
        if let Some(id) = cursor {
            candidates.push_str(&format!(" AND r.id>{id}"));
        }
        let available = size - list.len() as u64;
        // Seek from the nearer end for a deep local page. The pre-cursor
        // count cannot be used to seek backwards when returning a suffix.
        let (order, limit) = if let Some(n) = count.filter(|n| cursor.is_none() && offset > n / 2) {
            let take = available.min(n - offset);
            offset = n - offset - take;
            more = offset > 0;
            ("DESC", take)
        } else {
            ("ASC", available + 1)
        };
        let metadata = match view {
            View::Detail | View::Persisted => PUBLIC_METADATA,
            _ => "",
        };
        let mut stmt = db.prepare(&format!(
            "WITH page AS MATERIALIZED (
                SELECT r.id{candidates} ORDER BY r.id {order} LIMIT {limit} OFFSET {offset}
             )
             {SELECT}{metadata} FROM page CROSS JOIN routes r ON r.id=page.id
             JOIN scopes s ON s.seq=r.scope {SCOPE_JOINS} {DETAIL_JOINS}
             ORDER BY r.id"
        ))?;
        let mut rows = stmt.query(params_from_iter(values))?;
        let mut decoder = Decoder::new(db)?;
        while let Some(row) = rows.next()? {
            if list.len() as u64 == size {
                more = true;
                break;
            }
            let mut data = decoder.row_data(row)?;
            if !matches!(view, View::Management) {
                crate::external::project(&mut data, view, row)?;
            }
            list.push(data);
        }
        offset = 0;
    }
    let mut page = json!({"total":total,"page":p,"pageSize":size,"hasMore":more});
    if cursor_enabled {
        page["nextCursor"] = match list.last().filter(|_| more) {
            Some(last) => format!(
                "routes-v1:{}",
                last["routeId"].as_str().context("缺少路由标识")?
            )
            .into(),
            None => Value::Null,
        };
    }
    page["list"] = Value::Array(list);
    Ok(page)
}

const CLIENT_DATA: usize = column::NEXT;
const OWNER_DATA: usize = CLIENT_DATA + 1;
const OBSERVATION: &str = ",c.data AS client_data,o.data AS owner_data FROM routes r
    JOIN scopes s ON s.seq=r.scope";

fn observation(decoder: &mut Decoder<'_>, row: &Row<'_>) -> Result<(Value, Value, Value)> {
    let route = decoder.row_data(row)?;
    let mut client: Value = serde_json::from_str(row.get_ref(CLIENT_DATA)?.as_str()?)?;
    let mut peer: Value = serde_json::from_str(row.get_ref(OWNER_DATA)?.as_str()?)?;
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

    Ok((route, client, peer))
}

// Keep at most the requested number of observations, in global mask/ID
// order. Materialize winners while their source snapshot is still pinned.
pub(crate) fn scan_lens(
    dbs: &[SourceFile],
    query: &Value,
    limit: usize,
    mut visit: impl FnMut(Value, Value, Value) -> Result<()>,
) -> Result<bool> {
    use std::{cmp::Reverse, collections::BTreeMap};
    let filter = Filter::new(query)?;
    let mut selected = BTreeMap::new();
    let mut truncated = false;
    let sql = format!("{SELECT}{OBSERVATION} {SCOPE_JOINS} {DETAIL_JOINS} WHERE r.id=?");
    for file in dbs {
        let db = file.snapshot()?;
        let (candidates, values, _) = filter.candidates(&db, false)?;
        let mut stmt = db.prepare(&format!(
            "SELECT r.mask,r.id{candidates} ORDER BY r.mask DESC,r.id LIMIT {}",
            limit + 1
        ))?;
        let mut rows = stmt.query(params_from_iter(values))?;
        let mut decoder = Decoder::new(&db)?;
        let mut detail = db.prepare(&sql)?;
        while let Some(row) = rows.next()? {
            let (mask, id): (Option<u8>, i64) = row.try_into()?;
            let key = (Reverse(mask), id);
            if selected.len() == limit {
                truncated = true;
                if selected.keys().next_back().is_some_and(|last| key >= *last) {
                    break;
                }
                selected.pop_last();
            }
            let mut data = detail.query([id])?;
            let row = data.next()?.context("路由快照缺少已选记录")?;
            selected.insert(key, observation(&mut decoder, row)?);
        }
    }
    for (route, client, peer) in selected.into_values() {
        visit(route, client, peer)?;
    }
    Ok(truncated)
}

// Source ID is the leading SQL sort key. With one source per database it
// suffices to sort the connections and stream each complete NLRI group once.
pub(crate) fn scan_assurance(
    dbs: &[SourceFile],
    query: &Value,
    select_client: impl Fn(&Value) -> bool,
    mut visit: impl FnMut(Value, Value, Value) -> Result<()>,
) -> Result<usize> {
    let mut scanned = 0;
    let filter = Filter::new(query)?;
    let mut ordered = dbs.iter().collect::<Vec<_>>();
    ordered.sort_unstable_by_key(|file| &file.src);
    let sql = format!(
        "{SELECT}{OBSERVATION} {SCOPE_JOINS} {DETAIL_JOINS}
         JOIN annotations a ON a.id=r.meta WHERE 1{}{}{}
         ORDER BY s.src,s.afi,s.safi,r.prefix,substr(r.key,instr(r.key,'|')+1),
         COALESCE(json_extract(a.data,'$.vrfTableNames'), json_extract(o.data,'$.vrfTableNames')),r.id",
        filter.scope_sql,filter.generation("s.generation"),filter.route_sql
    );
    for file in ordered {
        let db = file.snapshot()?;
        let db = &db;
        let Some(client) = crate::store::client(db, &json!({"sourceId":file.src}))? else {
            continue;
        };
        if !select_client(&client) {
            continue;
        }
        // Count the source before applying state or query filters. The counters
        // and filtered rows belong to the very same SQLite read transaction.
        scanned += db.query_row(
            "SELECT COALESCE(SUM(active+stale),0) FROM scopes",
            [],
            |row| row.get::<_, usize>(0),
        )?;
        let mut stmt = db.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(&filter.values))?;
        let mut decoder = Decoder::new(db)?;
        while let Some(row) = rows.next()? {
            let (route, client, peer) = observation(&mut decoder, row)?;
            visit(route, client, peer)?;
        }
    }
    Ok(scanned)
}
