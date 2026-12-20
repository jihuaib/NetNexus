//! Normalize the v1 selectors. Clients can send complete rows from previous
//! responses, but only documented selector fields may reach the BMP reader.
use anyhow::{ensure, Context, Result};
use netnexus_bgp_codec::AddressFamily;
use netnexus_core::BmpQuery;
use serde_json::{json, Value};

const SELECTOR_CHARS: usize = 128;
const RD_HEX_CHARS: usize = 32;
const ID_CHARS: usize = 64;
const CURSOR_CHARS: usize = 512;
const FILTER_CHARS: usize = 32;
const ROUTE_STATE_CHARS: usize = 16;
const MAX_PAGE: u64 = 1_000_000;
const DEFAULT_PAGE_SIZE: u64 = 20;
const ROUTE_KEY_LIMIT: usize = 256 * 1024;

fn integer(parent: &Value, key: &str, min: u64, max: u64, default: Option<u64>) -> Result<u64> {
    let value = &parent[key];
    if value.is_null() || value == "" {
        return default.with_context(|| format!("{key}不能为空"));
    }
    value
        .as_u64()
        .or_else(|| {
            let number = value
                .as_f64()
                .or_else(|| value.as_str()?.trim().parse().ok())?;
            (number.fract() == 0.0 && number >= 0.0).then_some(number as u64)
        })
        .filter(|n| (min..=max).contains(n))
        .with_context(|| format!("{key}必须是{min}到{max}之间的整数"))
}

fn text(parent: &Value, key: &str, max: usize, required: bool) -> Result<String> {
    let value = &parent[key];
    if value.is_null() && !required {
        return Ok(String::new());
    }
    let text = match value {
        Value::Number(n) => n.to_string(),
        _ => value
            .as_str()
            .with_context(|| format!("{key}不能为空"))?
            .trim()
            .to_owned(),
    };
    ensure!(!required || !text.is_empty(), "{key}不能为空");
    ensure!(text.encode_utf16().count() <= max, "{key}长度不能超过{max}");
    ensure!(
        !text.bytes().any(|b| b.is_ascii_control()),
        "{key}不能包含控制字符"
    );
    Ok(text)
}

fn family(body: &Value, key: &str) -> Result<u64> {
    let id = integer(body, key, 1, u16::MAX.into(), None)?;
    ensure!(
        u8::try_from(id)
            .ok()
            .and_then(AddressFamily::from_app_id)
            .is_some(),
        "{key}不支持"
    );
    Ok(id)
}

fn client(body: &Value) -> Result<Value> {
    let row = &body["client"];
    ensure!(row.is_object(), "client必须是对象");
    Ok(json!({
        "localIp": text(row,"localIp",SELECTOR_CHARS,true)?,
        "localPort": integer(row,"localPort",0,u16::MAX.into(),None)?,
        "remoteIp": text(row,"remoteIp",SELECTOR_CHARS,true)?,
        "remotePort": integer(row,"remotePort",0,u16::MAX.into(),None)?,
    }))
}

fn owner(body: &Value, instance: bool) -> Result<Value> {
    let kind = if instance { "instance" } else { "session" };
    let row = &body[kind];
    ensure!(row.is_object(), "{kind}必须是对象");
    let mut result = json!({});
    let raw = format!("{kind}RdRaw");
    if !row[&raw].is_null() {
        result[&raw] = json!(text(row, &raw, RD_HEX_CHARS, true)?);
    }
    let key = format!("{kind}Type");
    result[&key] = json!(integer(row, &key, 0, u8::MAX.into(), None)?);
    let key = format!("{kind}Rd");
    result[&key] = json!(text(row, &key, SELECTOR_CHARS, true)?);
    if instance {
        result["addrFamilyType"] = json!(family(row, "addrFamilyType")?);
    } else {
        result["sessionIp"] = json!(text(row, "sessionIp", SELECTOR_CHARS, true)?);
        result["sessionAs"] = json!(integer(row, "sessionAs", 0, u32::MAX.into(), None)?);
    }
    Ok(result)
}

fn page(out: &mut Value, body: &Value, limit: usize, persisted: bool) -> Result<()> {
    let max = limit as u64;
    out["page"] = json!(integer(body, "page", 1, MAX_PAGE, Some(1))?);
    out["pageSize"] = json!(integer(
        body,
        "pageSize",
        1,
        max,
        Some(max.min(DEFAULT_PAGE_SIZE))
    )?);
    let state = text(body, "routeState", ROUTE_STATE_CHARS, false)?;
    ensure!(
        matches!(state.as_str(), "" | "active" | "stale" | "all"),
        "routeState不支持"
    );
    out["routeState"] = json!(if state.is_empty() { "active" } else { &state });
    let key = if persisted && !body["prefix"].is_null() && body["prefix"] != "" {
        "prefix"
    } else {
        "prefixFilter"
    };
    let prefix = text(body, key, SELECTOR_CHARS, false)?;
    if persisted {
        if !prefix.is_empty() {
            out["prefix"] = json!(prefix);
        }
    } else {
        out["prefixFilter"] = json!(prefix);
    }
    Ok(())
}

fn persistence(body: &Value, limit: usize) -> Result<Value> {
    let mut out = json!({});
    page(&mut out, body, limit, true)?;
    if !body["includeTotal"].is_null() {
        ensure!(
            body["includeTotal"].is_boolean(),
            "includeTotal必须是布尔值"
        );
        out["includeTotal"] = body["includeTotal"].clone();
    }
    for (key, length) in [
        ("cursor", CURSOR_CHARS),
        ("sourceId", ID_CHARS),
        ("scopeId", ID_CHARS),
        ("routeId", ID_CHARS),
        ("routeKey", ROUTE_KEY_LIMIT),
        ("scopeKind", FILTER_CHARS),
        ("ribType", FILTER_CHARS),
        ("eventType", FILTER_CHARS),
    ] {
        let value = text(body, key, length, false)?;
        if !value.is_empty() {
            out[key] = json!(value);
        }
    }
    const JS_MAX: u64 = (1 << 53) - 1;
    for (key, max) in [
        ("afi", u16::MAX.into()),
        ("safi", u8::MAX.into()),
        ("fromMs", JS_MAX),
        ("toMs", JS_MAX),
    ] {
        if !body[key].is_null() && body[key] != "" {
            out[key] = json!(integer(body, key, 0, max, None)?);
        }
    }
    Ok(out)
}

pub(super) fn normalize(query: BmpQuery, body: &Value, limit: usize) -> Result<Value> {
    use BmpQuery::*;
    ensure!(body.is_object(), "请求体必须是对象");
    let mut out = json!({});
    match query {
        Clients | PersistenceStatus => return Ok(out),
        PersistedRoutes => return persistence(body, limit),
        Sessions | Instances | SessionStatistics | InstanceStatistics => {
            return Ok(json!({"client":client(body)?}));
        }
        Routes | RouteDetail => {
            out["af"] = json!(family(body, "af")?);
            let rib = integer(body, "ribType", 0, u8::MAX.into(), None)?;
            ensure!(
                (1..=crate::RIB_NAMES.len() as u64).contains(&rib),
                "ribType不支持"
            );
            out["ribType"] = json!(rib);
            out["client"] = client(body)?;
            out["session"] = owner(body, false)?;
        }
        InstanceRoutes | InstanceRouteDetail => {
            out["client"] = client(body)?;
            out["instance"] = owner(body, true)?;
        }
    }
    if matches!(query, RouteDetail | InstanceRouteDetail) {
        out["routeKey"] = json!(text(body, "routeKey", ROUTE_KEY_LIMIT, true)?);
    } else {
        page(&mut out, body, limit, false)?;
    }
    Ok(out)
}
