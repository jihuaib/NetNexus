//! Persistent source, owner and RIB identities. Loc-RIB owners are per AFI/SAFI,
//! peer owners may each have multiple address families and policy stages.
use crate::{store::id, Emit};
use anyhow::{Context, Result};
use netnexus_bgp_codec::{afi, rd_type, safi, AddressFamily, RD_LEN};
use netnexus_bmp_codec::{peer_flags, peer_type, tlv_type, Peer, Tlv, ENTERPRISE_FLAG, GROUP_FLAG};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::net::Ipv4Addr;

// Stored RIB identifiers also appear in the route and statistics APIs.
pub(crate) mod rib_type {
    pub const LOCAL: u8 = 0;
    pub const PRE_IN: u8 = 1;
    pub const POST_IN: u8 = 2;
    pub const PRE_OUT: u8 = 4;
    pub const POST_OUT: u8 = 5;
}

pub(crate) mod route_update {
    pub const DELETE: u8 = 0;
    pub const UPDATE: u8 = 1;
    pub const STALE: u8 = 2;
}

const PEER_UP: u8 = 0;
pub(crate) const INDEX_MASK: u16 = !GROUP_FLAG;

pub(crate) const HEX_DIGITS_PER_BYTE: usize = 2;

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(
        String::with_capacity(HEX_DIGITS_PER_BYTE * bytes.len()),
        |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        },
    )
}

pub(crate) fn rd(bytes: &[u8; RD_LEN]) -> String {
    let [a, b, c, d, e, f, g, h] = *bytes;
    let last = u16::from_be_bytes([g, h]);
    match (a, b) {
        (0, rd_type::TWO_OCTET_AS) => format!(
            "{}:{}",
            u16::from_be_bytes([c, d]),
            u32::from_be_bytes([e, f, g, h])
        ),
        (0, rd_type::IPV4) => format!("{}:{last}", Ipv4Addr::new(c, d, e, f)),
        (0, rd_type::FOUR_OCTET_AS) => format!("{}:{last}", u32::from_be_bytes([c, d, e, f])),
        _ => hex(bytes),
    }
}

pub(crate) fn text(tlv: &Tlv) -> String {
    String::from_utf8_lossy(&tlv.value)
        .trim_matches('\0')
        .trim()
        .to_owned()
}

pub(crate) fn tlv_info(tlv: &Tlv) -> Value {
    let value = hex(&tlv.value);
    let (raw_type, raw_value, length) = if let Some(pen) = tlv.enterprise {
        (
            tlv.kind | ENTERPRISE_FLAG,
            format!("{pen:08x}{value}"),
            tlv.value.len() + size_of::<u32>(),
        )
    } else {
        (tlv.kind, value.clone(), tlv.value.len())
    };
    json!({"type":tlv.kind,"rawType":raw_type,"length":length,"enterprise":tlv.enterprise.is_some(),
        "enterpriseNumber":tlv.enterprise,"rawIndex":tlv.index.map(|n|n|if tlv.group{GROUP_FLAG}else{0}),"index":tlv.index.map(|v|v&INDEX_MASK),
        "group":tlv.group,"valueHex":value, "rawValueHex":raw_value,
        "valueText":std::str::from_utf8(&tlv.value).ok().filter(|s| !s.chars().any(char::is_control))})
}

pub(crate) fn counter_value(count: u64) -> Value {
    const JS_MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
    if count > JS_MAX_SAFE_INTEGER {
        json!(count.to_string())
    } else {
        json!(count)
    }
}

pub(crate) fn common_fields(tlv: &Tlv, data: &mut Value) {
    if let Some(seq) = tlv.sequence_number() {
        data["name"] = json!("Sequence Number");
        data["decoded"] = json!({"sequenceNumber":counter_value(seq)});
    } else if let Some((ty, seconds, micros)) = tlv.timestamp() {
        data["name"] = json!("Timestamp");
        data["decoded"] = json!({"seconds":seconds,"microseconds":micros});
        if let Some(kind) = ty {
            data["decoded"]["timestampType"] = json!(kind);
        }
    } else if let Some(flags) = tlv.extended_peer_flags() {
        data["name"] = json!("Extended Flags");
        data["decoded"] = json!({"flags":flags,"flagsHex":format!("0x{flags:02x}")});
    }
}

pub(crate) fn is_table_name(tlv: &Tlv) -> bool {
    !tlv.value.is_empty()
        && tlv.value.len() <= usize::from(u8::MAX)
        && tlv.value.iter().all(|v| !v.is_ascii_control())
}

pub(crate) fn peer_vrf(tlv: &Tlv) -> bool {
    tlv.enterprise.is_none()
        && tlv.index.is_none()
        && is_table_name(tlv)
        && matches!(tlv.kind, tlv_type::PEER_VRF_NAME | tlv_type::VRF_NAME)
}

pub(crate) fn peer_up_tlvs(items: &[Tlv]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|t| {
                let mut data = tlv_info(t);
                if t.index.is_some() {
                    common_fields(t, &mut data);
                } else if peer_vrf(t) {
                    data["name"] = json!("VRF/Table Name");
                }
                data
            })
            .collect(),
    )
}

pub(crate) fn tlvs(items: &[Tlv]) -> Value {
    Value::Array(items.iter().map(tlv_info).collect())
}

pub(crate) fn key(peer: &Peer) -> String {
    let kind = peer.peer_type;
    let rd = format!("raw:{}", hex(&peer.distinguisher));
    if kind == peer_type::LOC_RIB {
        format!("{kind}|{rd}|")
    } else {
        format!("{kind}|{rd}|{}|{}", peer.address, peer.asn)
    }
}

pub(crate) fn owner(peer: &Peer, af: AddressFamily) -> String {
    let prefix = key(peer);
    if peer.peer_type == peer_type::LOC_RIB {
        format!("{prefix}{}|{}", af.afi, af.safi)
    } else {
        prefix
    }
}

pub(crate) fn rib(peer: &Peer) -> u8 {
    if peer.peer_type == peer_type::LOC_RIB {
        return rib_type::LOCAL;
    }
    let outgoing = peer.flags & peer_flags::ADJ_RIB_OUT != 0;
    let post = peer.flags & peer_flags::POST_POLICY != 0;
    match (outgoing, post) {
        (false, false) => rib_type::PRE_IN,
        (false, true) => rib_type::POST_IN,
        (true, false) => rib_type::PRE_OUT,
        (true, true) => rib_type::POST_OUT,
    }
}

pub(crate) fn rib_value(rib: u8) -> Value {
    if rib == rib_type::LOCAL {
        json!("loc-rib")
    } else {
        json!(rib)
    }
}

pub(crate) fn peer_info(peer: &Peer) -> Value {
    let timestamp = peer.timestamp_seconds;
    let micros = peer.timestamp_microseconds;
    const MILLIS_PER_SECOND: u64 = 1_000;
    const MICROS_PER_MILLI: u64 = 1_000;
    let fractional = u64::from(micros) / MICROS_PER_MILLI;
    // Keep the raw subsecond field for diagnostics. A malformed fraction
    // must not carry into the timestamp of the following second.
    let ms = u64::from(timestamp) * MILLIS_PER_SECOND
        + if fractional < MILLIS_PER_SECOND {
            fractional
        } else {
            0
        };
    let mut value = json!({"isOnline":true,"peerUpTlvs":[],"peerDownTlvs":[],"vrfTableNames":[]});
    let prefix = if peer.peer_type == peer_type::LOC_RIB {
        "instance"
    } else {
        "session"
    };
    for (suffix, v) in [
        ("Type", json!(peer.peer_type)),
        ("Flags", json!(peer.flags)),
        ("Rd", json!(rd(&peer.distinguisher))),
        ("RdRaw", json!(format!("raw:{}", hex(&peer.distinguisher)))),
        ("Ip", json!(peer.address)),
        ("As", json!(peer.asn)),
        ("RouterId", json!(peer.bgp_identifier)),
        ("Timestamp", json!(timestamp)),
        ("TimestampMicroseconds", json!(micros)),
        ("TimestampMs", json!(ms)),
        ("State", json!(PEER_UP)),
    ] {
        value[format!("{prefix}{suffix}")] = v;
    }
    value[if peer.peer_type == peer_type::LOC_RIB {
        "rawInstanceFlags"
    } else {
        "rawSessionFlags"
    }] = json!(peer.raw_flags);
    value
}

pub(crate) fn scope_id(src: &str, owner: &str, af: AddressFamily, rib: u8) -> String {
    id(&format!("{src}|{owner}|{}|{}|{rib}", af.afi, af.safi))
}

pub(crate) fn ensure_scope(
    db: &Connection,
    src: &str,
    peer: &Peer,
    af: AddressFamily,
) -> Result<(String, bool)> {
    let owner = owner(peer, af);
    let rib = rib(peer);
    let scope = scope_id(src, &owner, af, rib);
    let added = db
        .prepare_cached(
            "INSERT OR IGNORE INTO scopes(id,src,owner,afi,safi,af,rib) VALUES (?,?,?,?,?,?,?)",
        )?
        .execute(params![
            scope,
            src,
            owner,
            af.afi,
            af.safi,
            af.app_id(),
            rib
        ])?;
    Ok((scope, added > 0))
}

pub(crate) fn summary(active: u64, stale: u64) -> Value {
    json!({"active":active,"stale":stale,"total":active+stale})
}

pub(crate) fn entity(db: &Connection, client: &Value, owner: &str) -> Result<Value> {
    let src = client["sourceId"].as_str().context("缺少源标识")?;
    let data = db.query_row(
        "SELECT data FROM owners WHERE src=? AND owner=?",
        params![src, owner],
        |row| row.get::<_, String>(0),
    )?;
    let mut result: Value = serde_json::from_str(&data)?;
    let instance = result.get("instanceType").is_some();
    let online = client["isOnline"] == true && result["isOnline"] == true;
    let state = client["connectionState"].clone();
    let mut scopes = Vec::new();
    let mut families = Vec::new();
    let mut types = Vec::new();
    let mut ribs = Vec::new();
    let mut active = 0;
    let mut stale = 0;
    mod column {
        pub(super) const SCOPE: usize = 0;
        pub(super) const AFI: usize = 1;
        pub(super) const SAFI: usize = 2;
        pub(super) const RIB: usize = 3;
        pub(super) const ACTIVE: usize = 4;
        pub(super) const STALE: usize = 5;
        pub(super) const EPOCH: usize = 6;
        pub(super) const EOR_EPOCH: usize = 7;
        pub(super) const STATE: usize = 8;
        pub(super) const REASON: usize = 9;
    }
    let mut st = db.prepare_cached(
        "SELECT s.id,s.afi,s.safi,s.rib,s.active,s.stale,e.epoch,e.eor,e.state,e.reason
         FROM scopes s JOIN epochs e ON e.scope=s.id WHERE s.src=? AND s.owner=? ORDER BY s.af,s.rib",
    )?;
    let mut rows = st.query(params![src, owner])?;
    while let Some(row) = rows.next()? {
        let scope: String = row.get(column::SCOPE)?;
        let af = AddressFamily {
            afi: row.get(column::AFI)?,
            safi: row.get(column::SAFI)?,
        };
        let rib = rib_value(row.get(column::RIB)?);
        let scope_active: u64 = row.get(column::ACTIVE)?;
        let scope_stale: u64 = row.get(column::STALE)?;
        active += scope_active;
        stale += scope_stale;
        let mut info = json!({"afi":af.afi,"safi":af.safi,"addrFamilyType":af.app_id(),"addrFamilyName":match (af.afi,af.safi){(afi::IPV4,safi::ENCAP)=>"IPv4 Encap",(afi::IPV6,safi::ENCAP)=>"IPv6 Encap",_=>af.name()}});
        if !families.contains(&info) {
            families.push(info.clone());
            types.push(af.app_id());
        }
        if !ribs.contains(&rib) {
            ribs.push(rib.clone());
        }
        info["currentEpoch"] = json!(row.get::<_, u64>(column::EPOCH)?);
        info["eorEpoch"] = json!(row.get::<_, Option<u64>>(column::EOR_EPOCH)?);
        info["scopeState"] = json!(row.get::<_, String>(column::STATE)?);
        info["staleReason"] = json!(row.get::<_, Option<String>>(column::REASON)?);
        if instance {
            result
                .as_object_mut()
                .unwrap()
                .extend(info.as_object().unwrap().clone());
            result["persistentScopeId"] = json!(scope);
            result["scopeId"] = json!(scope);
            result["isAddPath"] = result["addPathMap"][af.app_id().to_string()].clone();
        }
        info.as_object_mut().unwrap().extend(json!({
            "scopeId":scope,"persistentScopeId":scope,"persistentOwnerKey":owner,"ownerKey":owner,
            "persistentSourceId":src,"sourceId":src,"isOnline":online,"connectionState":state,
            "ribType":rib,"routeSummary":summary(scope_active,scope_stale)
        }).as_object().unwrap().clone());
        scopes.push(info);
    }
    result.as_object_mut().unwrap().extend(json!({
        "sourceId":src,"persistentSourceId":src,"persistentOwnerKey":owner,"ownerKey":owner,
        "persistentConnectionId":client["persistentConnectionId"],"connectionState":state,"isOnline":online,
        "enabledAddrFamilyTypes":types,"enabledAddressFamilies":families,"ribTypes":ribs,
        "routeScopes":scopes,"routeSummary":summary(active,stale)
    }).as_object().unwrap().clone());
    result[if instance {
        "instanceState"
    } else {
        "sessionState"
    }] = json!(u8::from(!online));
    Ok(result)
}

pub(crate) fn owners(db: &Connection, client: &Value, instance: bool) -> Result<Value> {
    let mut st =
        db.prepare("SELECT owner FROM owners WHERE src=? AND instance=? ORDER BY rowid")?;
    let rows = st.query_map(params![client["sourceId"].as_str(), instance], |r| {
        r.get::<_, String>(0)
    })?;
    let mut owners = Vec::new();
    for row in rows {
        owners.push(entity(db, client, &row?)?);
    }
    Ok(Value::Array(owners))
}

pub(crate) fn event(emit: &Emit, client: &Value, kind: &str, mut data: Value) {
    data["clientKey"] = client["clientKey"].clone();
    data["connectionKey"] = client["connectionKey"].clone();
    data["sourceId"] = client["sourceId"].clone();
    data["persistentSourceId"] = client["sourceId"].clone();
    data["client"] = client.clone();
    if let Some(info) = data["client"].as_object_mut() {
        info.remove("rawTlvs");
        info.remove("terminationTlvs");
    }
    emit(kind, data);
}

pub(crate) fn updated(db: &Connection, emit: &Emit, client: &Value, owner: &str) -> Result<()> {
    let info = entity(db, client, owner)?;
    if info.get("instanceType").is_some() {
        event(emit, client, "bmp:instanceUpdate", json!({"instance":info}));
    } else {
        event(emit, client, "bmp:sessionUpdate", json!({"session":info}));
    }
    Ok(())
}

pub(crate) fn changed(
    db: &Connection,
    emit: &Emit,
    client: &Value,
    scope: &str,
    kind: u8,
    count: usize,
) -> Result<()> {
    let (owner, af, rib, raw): (String, u8, u8, String) = db
        .prepare_cached(
            "SELECT s.owner,s.af,s.rib,o.data FROM scopes s JOIN owners o USING(src,owner)
         WHERE s.id=? AND s.src=?",
        )?
        .query_row(params![scope, client["sourceId"].as_str()], |r| {
            r.try_into()
        })?;
    let mut metadata: Value = serde_json::from_str(&raw)?;
    metadata
        .as_object_mut()
        .context("无效的监控对象")?
        .retain(|key, _| {
            matches!(
                key.as_str(),
                "sessionType"
                    | "sessionRd"
                    | "sessionRdRaw"
                    | "sessionIp"
                    | "sessionAs"
                    | "instanceType"
                    | "instanceRd"
                    | "instanceRdRaw"
            )
        });
    let mut data = json!({"scopeId":scope,"persistentScopeId":scope,"ownerKey":owner,
        "persistentOwnerKey":owner,"af":af,"ribType":rib_value(rib),"type":kind,"changedCount":count});
    for field in [
        "scopeId",
        "persistentScopeId",
        "ownerKey",
        "persistentOwnerKey",
    ] {
        metadata[field] = data[field].clone();
    }
    metadata["addrFamilyType"] = json!(af);
    data[if rib == rib_type::LOCAL {
        "instance"
    } else {
        "session"
    }] = metadata;
    event(
        emit,
        client,
        if rib == rib_type::LOCAL {
            "bmp:instanceRouteUpdate"
        } else {
            "bmp:routeUpdate"
        },
        data,
    );
    Ok(())
}
