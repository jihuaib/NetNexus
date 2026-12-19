//! Persistent source, owner and RIB identities. Loc-RIB owners are per AFI/SAFI,
//! peer owners may each have multiple address families and policy stages.
use crate::{store::id, Emit};
use anyhow::{Context, Result};
use netnexus_bgp_codec::AddressFamily;
use netnexus_bmp_codec::{Peer, Tlv};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::net::Ipv4Addr;

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(2 * bytes.len()), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

pub(crate) fn rd(bytes: &[u8; 8]) -> String {
    let [a, b, c, d, e, f, g, h] = *bytes;
    let last = u16::from_be_bytes([g, h]);
    match u16::from_be_bytes([a, b]) {
        0 => format!(
            "{}:{}",
            u16::from_be_bytes([c, d]),
            u32::from_be_bytes([e, f, g, h])
        ),
        1 => format!("{}:{last}", Ipv4Addr::new(c, d, e, f)),
        2 => format!("{}:{last}", u32::from_be_bytes([c, d, e, f])),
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
    json!({"type":tlv.kind,"length":tlv.value.len(),"enterprise":tlv.enterprise.is_some(),
        "enterpriseNumber":tlv.enterprise,"rawIndex":tlv.index.map(|n|n|if tlv.group{32768}else{0}),"index":tlv.index.map(|v|v&32767),
        "group":tlv.group,"valueHex":hex(&tlv.value),
        "valueText":std::str::from_utf8(&tlv.value).ok().filter(|s| !s.chars().any(char::is_control))})
}

pub(crate) fn tlvs(items: &[Tlv]) -> Value {
    Value::Array(items.iter().map(tlv_info).collect())
}

pub(crate) fn key(peer: &Peer) -> String {
    let kind = peer.peer_type;
    let rd = format!("raw:{}", hex(&peer.distinguisher));
    if kind == 3 {
        format!("3|{rd}|")
    } else {
        format!("{kind}|{rd}|{}|{}", peer.address, peer.asn)
    }
}

pub(crate) fn owner(peer: &Peer, af: AddressFamily) -> String {
    let prefix = key(peer);
    if peer.peer_type == 3 {
        format!("{prefix}{}|{}", af.afi, af.safi)
    } else {
        prefix
    }
}

pub(crate) fn rib(peer: &Peer) -> u8 {
    if peer.peer_type == 3 {
        return 0;
    }
    let outgoing = peer.flags & 0x10 != 0;
    let post = peer.flags & 0x40 != 0;
    if outgoing {
        4 + u8::from(post)
    } else {
        1 + u8::from(post)
    }
}

pub(crate) fn rib_value(rib: u8) -> Value {
    if rib == 0 {
        json!("loc-rib")
    } else {
        json!(rib)
    }
}

pub(crate) fn peer_info(peer: &Peer) -> Value {
    let timestamp = peer.timestamp_seconds;
    let micros = peer.timestamp_microseconds;
    let ms = u64::from(timestamp) * 1000 + u64::from(micros) / 1000;
    let mut value = json!({"isOnline":true,"peerUpTlvs":[],"peerDownTlvs":[],"vrfTableNames":[]});
    let prefix = if peer.peer_type == 3 {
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
        ("State", json!(0)),
    ] {
        value[format!("{prefix}{suffix}")] = v;
    }
    value[if peer.peer_type == 3 {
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
    let mut st = db.prepare_cached(
        "SELECT s.id,s.afi,s.safi,s.rib,s.active,s.stale,e.epoch,e.eor,e.state,e.reason
         FROM scopes s JOIN epochs e ON e.scope=s.id WHERE s.src=? AND s.owner=? ORDER BY s.af,s.rib",
    )?;
    let mut rows = st.query(params![src, owner])?;
    while let Some(row) = rows.next()? {
        let scope: String = row.get(0)?;
        let af = AddressFamily {
            afi: row.get(1)?,
            safi: row.get(2)?,
        };
        let rib = rib_value(row.get(3)?);
        let a: u64 = row.get(4)?;
        let s: u64 = row.get(5)?;
        active += a;
        stale += s;
        let mut info = json!({"afi":af.afi,"safi":af.safi,"addrFamilyType":af.app_id(),"addrFamilyName":match (af.afi,af.safi){(1,7)=>"IPv4 Encap",(2,7)=>"IPv6 Encap",_=>af.name()}});
        if !families.contains(&info) {
            families.push(info.clone());
            types.push(af.app_id());
        }
        if !ribs.contains(&rib) {
            ribs.push(rib.clone());
        }
        info["currentEpoch"] = json!(row.get::<_, u64>(6)?);
        info["eorEpoch"] = json!(row.get::<_, Option<u64>>(7)?);
        info["scopeState"] = json!(row.get::<_, String>(8)?);
        info["staleReason"] = json!(row.get::<_, Option<String>>(9)?);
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
            "ribType":rib,"routeSummary":summary(a,s)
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
    let (owner, af, rib, raw) = db
        .prepare_cached(
            "SELECT s.owner,s.af,s.rib,o.data FROM scopes s JOIN owners o USING(src,owner)
         WHERE s.id=? AND s.src=?",
        )?
        .query_row(params![scope, client["sourceId"].as_str()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, u8>(1)?,
                r.get::<_, u8>(2)?,
                r.get::<_, String>(3)?,
            ))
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
    data[if rib == 0 { "instance" } else { "session" }] = metadata;
    event(
        emit,
        client,
        if rib == 0 {
            "bmp:instanceRouteUpdate"
        } else {
            "bmp:routeUpdate"
        },
        data,
    );
    Ok(())
}
