//! Accounting session state and RFC 5176 selection. Only verified requests reach this module.
use crate::{engine::Reply, wire::*};
use indexmap::IndexMap;
use serde_json::{json, Value};
use std::net::IpAddr;

// Leave headroom for the transport's JSON envelope. Large session collections
// are fetched through the list resource instead of repeated on every event.
const MAX_SESSION_BYTES: usize = 8 * 1024 * 1024;
const INLINE_SESSION_BYTES: usize = 128 * 1024;

struct Session {
    data: Value,
    bytes: usize,
    // Opaque identifiers must match exactly but must not be exposed to the UI.
    opaque: Vec<(u8, Vec<u8>)>,
}

#[derive(Default)]
pub struct Sessions {
    entries: IndexMap<String, Session>,
    bytes: usize,
}

fn status_text(status: Option<u32>) -> String {
    match status {
        Some(ACCT_START) => "Start".into(),
        Some(ACCT_STOP) => "Stop".into(),
        Some(ACCT_INTERIM) => "Interim-Update".into(),
        Some(ACCT_ON) => "Accounting-On".into(),
        Some(ACCT_OFF) => "Accounting-Off".into(),
        Some(value) => format!("Acct-Status-{value}"),
        None => "Acct-Status-null".into(),
    }
}

fn is_opaque(kind: u8) -> bool {
    matches!(
        kind,
        VENDOR_SPECIFIC | CHARGEABLE_USER_IDENTITY | FRAMED_INTERFACE_ID
    )
}

fn identifies(kind: u8) -> bool {
    matches!(
        kind,
        USER_NAME
            | NAS_IP_ADDRESS
            | NAS_IPV6_ADDRESS
            | NAS_IDENTIFIER
            | NAS_PORT
            | FRAMED_IP_ADDRESS
            | FRAMED_IPV6_PREFIX
            | CALLING_STATION_ID
            | CALLED_STATION_ID
            | ACCT_SESSION_ID
            | ACCT_MULTI_SESSION_ID
            | NAS_PORT_ID
    ) || is_opaque(kind)
}

fn authorizes(kind: u8) -> bool {
    matches!(
        kind,
        SERVICE_TYPE
            | FILTER_ID
            | FRAMED_IP_ADDRESS
            | FRAMED_IPV6_PREFIX
            | FRAMED_IP_NETMASK
            | SESSION_TIMEOUT
            | IDLE_TIMEOUT
            | CLASS
    )
}

impl Session {
    fn matches(&self, attr: Attribute<'_>) -> bool {
        let field = match attr.kind {
            USER_NAME => "userName",
            NAS_IP_ADDRESS => "nasIpAddress",
            NAS_IPV6_ADDRESS => "nasIpv6Address",
            NAS_IDENTIFIER => "nasIdentifier",
            NAS_PORT => return attr.integer().is_some_and(|n| self.data["nasPort"] == n),
            FRAMED_IP_ADDRESS => "framedIpAddress",
            FRAMED_IPV6_PREFIX => "framedIpv6Prefix",
            CALLING_STATION_ID => "callingStationId",
            CALLED_STATION_ID => "calledStationId",
            ACCT_SESSION_ID => "acctSessionId",
            ACCT_MULTI_SESSION_ID => "acctMultiSessionId",
            NAS_PORT_ID => "nasPortId",
            _ => {
                return self
                    .opaque
                    .iter()
                    .any(|(kind, bytes)| *kind == attr.kind && bytes == attr.bytes)
            }
        };
        let expected = attr.text();
        !expected.is_empty()
            && (self.data[field] == expected
                || (matches!(attr.kind, NAS_IP_ADDRESS | NAS_IPV6_ADDRESS)
                    && self.data["nasAddress"] == expected))
    }
}

impl Sessions {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn list(&self) -> Value {
        Value::Array(self.entries.values().map(|s| s.data.clone()).collect())
    }

    pub fn event(&self) -> Value {
        let mut data = json!({"sessionCount": self.len()});
        if self.bytes + self.len() <= INLINE_SESSION_BYTES {
            data["sessions"] = self.list();
        }
        data
    }

    fn remove(&mut self, key: &str) {
        if let Some(session) = self.entries.shift_remove(key) {
            self.bytes -= session.bytes;
        }
    }

    pub fn account(
        &mut self,
        packet: &Packet<'_>,
        client: IpAddr,
        now: &str,
    ) -> Result<Reply, &'static str> {
        let v4 = packet.text(NAS_IP_ADDRESS);
        let v6 = packet.text(NAS_IPV6_ADDRESS);
        let nas = [&v4, &v6]
            .into_iter()
            .find(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| client.to_string());
        let nas_identifier = packet.text(NAS_IDENTIFIER);
        let user = packet.text(USER_NAME);
        let user = if user.is_empty() { "-" } else { &user };
        let session_id = packet.text(ACCT_SESSION_ID);
        let calling = packet.text(CALLING_STATION_ID);
        let port = packet.integer(NAS_PORT);
        let key = if session_id.is_empty() {
            let port = port
                .map(|n| n.to_string())
                .unwrap_or_else(|| "-".to_owned());
            let station = if calling.is_empty() { "-" } else { &calling };
            format!("{user}|{nas}|{port}|{station}")
        } else {
            session_id.clone()
        };
        let status = packet.integer(ACCT_STATUS_TYPE);
        let mut reply = Reply::new(ACCOUNTING_RESPONSE, status_text(status));
        reply.session_key = Some(key.clone());
        match status {
            Some(ACCT_STOP) => self.remove(&key),
            Some(ACCT_OFF) => {
                self.entries.retain(|_, session| {
                    let matches = session.data["nasAddress"] == nas
                        || (!v4.is_empty() && session.data["nasIpAddress"] == v4)
                        || (!v6.is_empty() && session.data["nasIpv6Address"] == v6)
                        || (!nas_identifier.is_empty()
                            && session.data["nasIdentifier"] == nas_identifier);
                    if matches {
                        self.bytes -= session.bytes;
                    }
                    !matches
                });
            }
            Some(ACCT_START | ACCT_INTERIM) => {
                let previous = self.entries.get(&key);
                let mut data = previous
                    .map_or_else(|| json!({"startedAt": now}), |session| session.data.clone());
                let base = json!({
                    "key": key, "userName": user, "acctSessionId": session_id,
                    "acctMultiSessionId": packet.text(ACCT_MULTI_SESSION_ID), "nasAddress": nas,
                    "nasIpAddress": v4, "nasIpv6Address": v6, "nasIdentifier": nas_identifier,
                    "nasPort": port, "nasPortId": packet.text(NAS_PORT_ID),
                    "framedIpAddress": packet.text(FRAMED_IP_ADDRESS), "framedIpv6Prefix": packet.text(FRAMED_IPV6_PREFIX),
                    "callingStationId": calling, "calledStationId": packet.text(CALLED_STATION_ID),
                    "lastStatusType": status, "lastStatusText":reply.message, "lastUpdateAt":now,
                    "attributes":packet.summary()
                });
                if let (Value::Object(target), Value::Object(fields)) = (&mut data, base) {
                    target.extend(fields);
                }
                let bytes = data.to_string().len();
                let total = self.bytes - previous.map_or(0, |s| s.bytes) + bytes;
                if total > MAX_SESSION_BYTES {
                    return Err("RADIUS 会话存储已满");
                }
                let opaque = packet
                    .attrs
                    .iter()
                    .filter(|a| is_opaque(a.kind))
                    .map(|a| (a.kind, a.bytes.to_vec()))
                    .collect();
                self.entries.insert(
                    key,
                    Session {
                        data,
                        bytes,
                        opaque,
                    },
                );
                self.bytes = total;
            }
            _ => return Ok(reply),
        }
        reply.changed = true;
        Ok(reply)
    }

    pub fn dynamic(&mut self, packet: &Packet<'_>, now: &str) -> Reply {
        let disconnect = packet.code == DISCONNECT_REQUEST;
        match self.apply(packet, now, disconnect) {
            Ok(count) => {
                let mut reply = if disconnect {
                    Reply::new(DISCONNECT_ACK, format!("Disconnect 已移除 {count} 个会话"))
                } else {
                    Reply::new(COA_ACK, format!("CoA 已更新 {count} 个会话"))
                };
                reply.changed = true;
                reply
            }
            Err((cause, message)) => {
                let mut reply =
                    Reply::new(if disconnect { DISCONNECT_NAK } else { COA_NAK }, message);
                reply
                    .attrs
                    .push(ERROR_CAUSE, &cause.to_be_bytes())
                    .expect("fixed error cause fits");
                reply
            }
        }
    }

    fn apply(
        &mut self,
        packet: &Packet<'_>,
        now: &str,
        disconnect: bool,
    ) -> Result<usize, (u32, String)> {
        if !disconnect && packet.integer(SERVICE_TYPE) == Some(SERVICE_AUTHORIZE_ONLY) {
            return Err((UNSUPPORTED_SERVICE, "不支持 Authorize-Only CoA".into()));
        }
        for attr in &packet.attrs {
            if !(identifies(attr.kind)
                || matches!(attr.kind, PROXY_STATE | MESSAGE_AUTHENTICATOR)
                || (!disconnect && authorizes(attr.kind)))
            {
                return Err((
                    UNSUPPORTED_ATTRIBUTE,
                    format!("不支持属性 {}", attribute_name(attr.kind)),
                ));
            }
        }
        // Framed addresses can either select a session or replace its address.
        // Prefer unambiguous identifiers when both are present on a CoA.
        let strict = !disconnect
            && packet
                .attrs
                .iter()
                .any(|a| identifies(a.kind) && !authorizes(a.kind));
        let filters: Vec<_> = packet
            .attrs
            .iter()
            .filter(|a| identifies(a.kind) && !(strict && authorizes(a.kind)))
            .collect();
        if filters.is_empty() {
            return Err((MISSING_ATTRIBUTE, "缺少会话标识属性".into()));
        }
        let keys: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, s)| filters.iter().all(|a| s.matches(**a)))
            .map(|(key, _)| key.clone())
            .collect();
        if keys.is_empty() {
            return Err((SESSION_NOT_FOUND, "未找到匹配会话".into()));
        }
        if disconnect {
            for key in &keys {
                self.remove(key);
            }
        } else {
            // Stage all matching entries before making a multi-session update visible.
            let mut total = self.bytes;
            let mut updates = Vec::new();
            for key in &keys {
                let session = &self.entries[key];
                let mut data = session.data.clone();
                update_authorization(&mut data, packet, now);
                let bytes = data.to_string().len();
                total = total - session.bytes + bytes;
                if total > MAX_SESSION_BYTES {
                    return Err((RESOURCES_UNAVAILABLE, "RADIUS 会话存储已满".into()));
                }
                updates.push((key, data, bytes));
            }
            for (key, data, bytes) in updates {
                let session = &mut self.entries[key];
                session.data = data;
                session.bytes = bytes;
            }
            self.bytes = total;
        }
        Ok(keys.len())
    }
}

fn update_authorization(data: &mut Value, packet: &Packet<'_>, now: &str) {
    let filters: Vec<_> = packet.all(FILTER_ID).map(Attribute::text).collect();
    if !filters.is_empty() {
        data["filterIds"] = json!(filters);
    }
    for (kind, key) in [
        (FRAMED_IP_ADDRESS, "framedIpAddress"),
        (FRAMED_IPV6_PREFIX, "framedIpv6Prefix"),
        (FRAMED_IP_NETMASK, "framedIpNetmask"),
        (CLASS, "classAttribute"),
    ] {
        if packet.value(kind).is_some() {
            data[key] = json!(packet.text(kind));
        }
    }
    for (kind, key) in [
        (SESSION_TIMEOUT, "sessionTimeout"),
        (IDLE_TIMEOUT, "idleTimeout"),
        (SERVICE_TYPE, "serviceType"),
    ] {
        if let Some(value) = packet.integer(kind) {
            data[key] = json!(value);
        }
    }
    data["lastCoaAt"] = json!(now);
}
