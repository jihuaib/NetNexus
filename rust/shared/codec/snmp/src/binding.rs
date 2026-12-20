//! Adapt the library's typed values to the MIB browser's existing JSON model.
use anyhow::{bail, ensure, Context, Result};
use async_snmp::{
    ber::{
        tag::{application, context, universal},
        Decoder, EncodeBuf,
    },
    Oid, Value as Smi, VarBind,
};
use bytes::Bytes;
use serde_json::{json, Value};
use std::net::Ipv4Addr;

// Accept the integral forms of the Electron editor's Number(value), without
// rounding a Counter64 through a floating-point intermediate.
fn set_integer<T: TryFrom<i128>>(text: &str) -> Option<T> {
    if let Ok(integer) = text.parse::<i128>() {
        return T::try_from(integer).ok();
    }
    let radix = match text.as_bytes() {
        [b'0', b'x' | b'X', ..] => Some(16),
        [b'0', b'o' | b'O', ..] => Some(8),
        [b'0', b'b' | b'B', ..] => Some(2),
        _ => None,
    };
    if let Some(radix) = radix {
        let digits = &text[2..];
        if digits.starts_with(['+', '-']) {
            return None;
        }
        return T::try_from(i128::from_str_radix(digits, radix).ok()?).ok();
    }
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((base, e)) => (base, e.parse::<i32>().ok()?),
        None => (text, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut digits = format!("{whole}{fraction}");
    let unsigned = digits.strip_prefix(['+', '-']).unwrap_or(&digits);
    if !unsigned.is_empty() && unsigned.bytes().all(|b| b == b'0') {
        return T::try_from(0).ok();
    }
    let scale = exponent.checked_sub(i32::try_from(fraction.len()).ok()?)?;
    if scale < 0 {
        let cut = digits.len().checked_sub(scale.unsigned_abs() as usize)?;
        if !digits.get(cut..)?.bytes().all(|b| b == b'0') {
            return None;
        }
        digits.truncate(cut);
    }
    let integer = digits.parse::<i128>().ok()?;
    let factor = 10_i128.checked_pow(scale.max(0) as u32)?;
    T::try_from(integer.checked_mul(factor)?).ok()
}

pub fn set_value(kind: &str, value: &str) -> Result<Smi> {
    ensure!(!value.is_empty(), "请输入 SET 值");
    let normalized: String = kind
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '_' | '-'))
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let text = value.trim();
    let unsigned = || set_integer::<u32>(text).context("请输入 32 位无符号整数");
    Ok(match normalized.as_str() {
        "integer" | "integer32" | "boolean" | "truthvalue" | "rowstatus" => {
            Smi::Integer(set_integer(text).context("请输入 32 位整数")?)
        }
        "octetstring" | "displaystring" | "string" => {
            Smi::OctetString(Bytes::copy_from_slice(value.as_bytes()))
        }
        "objectidentifier" | "oid" => {
            let oid = text.parse::<Oid>().context("SET 的 OID 无效")?;
            oid.validate_for_wire().context("SET 的 OID 超出范围")?;
            Smi::ObjectIdentifier(oid)
        }
        "ipaddress" => Smi::IpAddress(
            text.parse::<Ipv4Addr>()
                .context("SET 的 IP 地址无效")?
                .octets(),
        ),
        "counter" | "counter32" => Smi::Counter32(unsigned()?),
        "gauge" | "gauge32" | "unsigned32" => Smi::Gauge32(unsigned()?),
        "timeticks" => Smi::TimeTicks(unsigned()?),
        "counter64" => Smi::Counter64(set_integer(text).context("请输入 64 位无符号整数")?),
        _ => bail!("不支持的 SET 类型"),
    })
}

fn binary(bytes: &[u8]) -> Value {
    let hex = hex::encode(bytes);
    let text = std::str::from_utf8(bytes).ok().filter(|s| {
        s.chars().all(|c| {
            matches!(c, '\t' | '\r' | '\n') || (!c.is_control() && c != char::REPLACEMENT_CHARACTER)
        })
    });
    json!({
        "value": text.unwrap_or(&hex),
        "valueEncoding": if text.is_some() { "utf8" } else { "hex" },
        "valueHex": hex,
        "rawValueLength": bytes.len(),
    })
}

pub fn binding(varbind: &VarBind) -> Result<Value> {
    let (tag, name, mut row) = match &varbind.value {
        Smi::Integer(n) => (universal::INTEGER, "Integer", json!({"value": n})),
        Smi::OctetString(bytes) => (universal::OCTET_STRING, "OctetString", binary(bytes)),
        Smi::Null => (universal::NULL, "Null", json!({"value": null})),
        Smi::ObjectIdentifier(oid) => (
            universal::OBJECT_IDENTIFIER,
            "OID",
            json!({"value": oid.to_string()}),
        ),
        Smi::IpAddress(bytes) => (
            application::IP_ADDRESS,
            "IpAddress",
            json!({"value": Ipv4Addr::from(*bytes)}),
        ),
        Smi::Counter32(n) => (application::COUNTER32, "Counter", json!({"value": n})),
        Smi::Gauge32(n) => (application::GAUGE32, "Gauge", json!({"value": n})),
        Smi::UInteger32(n) => (application::UINTEGER32, "UInteger32", json!({"value": n})),
        Smi::TimeTicks(n) => (application::TIMETICKS, "TimeTicks", json!({"value": n})),
        Smi::Opaque(bytes) => (application::OPAQUE, "Opaque", binary(bytes)),
        Smi::Nsap(bytes) => (application::NSAP, "Nsap", binary(bytes)),
        Smi::Counter64(n) => {
            // net-snmp exposes Counter64 as a Buffer, including the leading
            // sign octet. Recreate it without rounding through a JS number.
            let mut buf = EncodeBuf::new();
            buf.push_integer64(*n);
            let mut decoder = Decoder::new(buf.finish());
            let len = decoder.expect_tag(application::COUNTER64)?;
            (
                application::COUNTER64,
                "Counter64",
                binary(&decoder.read_bytes(len)?),
            )
        }
        Smi::NoSuchObject => (
            context::NO_SUCH_OBJECT,
            "NoSuchObject",
            json!({"value": null}),
        ),
        Smi::NoSuchInstance => (
            context::NO_SUCH_INSTANCE,
            "NoSuchInstance",
            json!({"value": null}),
        ),
        Smi::EndOfMibView => (
            context::END_OF_MIB_VIEW,
            "EndOfMibView",
            json!({"value": null}),
        ),
        Smi::Unknown { tag, data } => (*tag, "Unknown", binary(data)),
        _ => bail!("不支持的 SNMP 变量类型"),
    };
    row["oid"] = varbind.oid.to_string().into();
    row["type"] = tag.into();
    row["typeName"] = name.into();
    Ok(row)
}
