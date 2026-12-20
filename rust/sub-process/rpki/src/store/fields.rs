//! The renderer and JSON feeds use several spellings for the same field.
use super::model::{Aspa, Roa, RouterKey};
use crate::rtr::wire::{AFI_IPV4, AFI_IPV6, MAX_PROVIDER_ASNS, MAX_SPKI_BYTES, SKI_BYTES};
use anyhow::{anyhow, ensure, Result};
use serde_json::{json, Value};
use std::net::IpAddr;

pub(super) const IP_TYPE_V4: u8 = 1;
pub(super) const IP_TYPE_V6: u8 = 2;
const BOTH_FAMILIES: u8 = AFI_IPV4 | AFI_IPV6;

pub(super) fn field<'a>(item: &'a Value, names: &[&str]) -> Option<&'a Value> {
    names
        .iter()
        .find_map(|name| item.get(name).filter(|v| !v.is_null()))
}

pub(super) fn number(value: &Value) -> Option<u64> {
    match value {
        Value::Number(n) => n.as_u64().or_else(|| {
            let f = n.as_f64()?;
            (f >= 0.0 && f.fract() == 0.0 && f < u64::MAX as f64).then_some(f as u64)
        }),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn parse_asn(text: &str) -> Option<u32> {
    let text = text.trim();
    if text.get(..2).is_some_and(|s| s.eq_ignore_ascii_case("AS")) {
        text[2..].trim().parse().ok()
    } else {
        text.parse().ok()
    }
}

pub(super) fn asn(value: &Value) -> Option<u32> {
    match value {
        Value::String(text) => parse_asn(text),
        _ => number(value)?.try_into().ok(),
    }
}

fn length(value: &Value) -> Option<u8> {
    number(value)?.try_into().ok()
}

pub(super) fn network(ip: IpAddr, mask: u8) -> Option<IpAddr> {
    let mask = u32::from(mask);
    Some(match ip {
        IpAddr::V4(address) => {
            let shift = u32::BITS.checked_sub(mask)?;
            let netmask = u32::MAX.checked_shl(shift).unwrap_or(0);
            IpAddr::V4((u32::from(address) & netmask).into())
        }
        IpAddr::V6(address) => {
            let shift = u128::BITS.checked_sub(mask)?;
            let netmask = u128::MAX.checked_shl(shift).unwrap_or(0);
            IpAddr::V6((u128::from(address) & netmask).into())
        }
    })
}

// Match ipaddr.js toNormalizedString(), including the text used in partial searches.
pub(super) fn address(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => {
            let [a, b, c, d, e, f, g, h] = address.segments();
            format!("{a:x}:{b:x}:{c:x}:{d:x}:{e:x}:{f:x}:{g:x}:{h:x}")
        }
    }
}

impl Roa {
    pub(super) fn parse(item: &Value) -> Option<Self> {
        let asn = asn(field(
            item,
            &[
                "asn",
                "ASN",
                "originAsn",
                "origin_asn",
                "originAS",
                "origin_as",
                "sourceAs",
                "source_as",
                "asID",
                "asid",
            ],
        )?)?;
        let prefix = field(
            item,
            &[
                "prefix",
                "ipPrefix",
                "ip_prefix",
                "IP Prefix",
                "route",
                "network",
                "cidr",
            ],
        )
        .and_then(Value::as_str)
        .and_then(|p| p.rsplit_once('/'));
        let (ip, mask) = if let Some((ip, len)) = prefix {
            (ip, len.trim().parse().ok()?)
        } else {
            (
                field(item, &["ip", "addr", "address"])?.as_str()?,
                length(field(
                    item,
                    &["mask", "prefixLength", "prefix_length", "length"],
                )?)?,
            )
        };
        let ip = network(ip.trim().parse().ok()?, mask)?;
        let max_length = match field(
            item,
            &[
                "maxLength",
                "max_length",
                "maxPrefixLength",
                "max_prefix_length",
                "maximalLength",
                "Max Length",
                "max",
            ],
        ) {
            Some(value) => length(value)?,
            None => mask,
        };
        let width = if ip.is_ipv4() { u32::BITS } else { u128::BITS };
        if mask > max_length || u32::from(max_length) > width {
            return None;
        }
        Some(Self {
            ip,
            mask,
            max_length,
            asn,
        })
    }

    pub(super) fn ip_type(&self) -> u8 {
        if self.ip.is_ipv4() {
            IP_TYPE_V4
        } else {
            IP_TYPE_V6
        }
    }

    pub(super) fn json(&self) -> Value {
        json!({
            "ipType": self.ip_type(), "ip": address(self.ip), "mask": self.mask.to_string(),
            "maxLength": self.max_length.to_string(), "asn": self.asn.to_string()
        })
    }
}

fn afi(value: &Value) -> Option<u8> {
    if value.is_number() {
        return length(value).filter(|flags| (AFI_IPV4..=BOTH_FAMILIES).contains(flags));
    }
    let token: String = value
        .as_str()?
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != '_')
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    match token.as_str() {
        "1" | "ipv4" | "ip4" | "v4" | "afiipv4" => Some(AFI_IPV4),
        "2" | "ipv6" | "ip6" | "v6" | "afiipv6" => Some(AFI_IPV6),
        "3" | "both" | "all" => Some(BOTH_FAMILIES),
        s if s.contains("v4") && s.contains("v6") => Some(BOTH_FAMILIES),
        _ => None,
    }
}

impl Aspa {
    pub(super) fn parse(item: &Value) -> Option<Self> {
        Self::from_fields(item, None)
    }

    pub(super) fn from_form(item: &Value) -> Option<Self> {
        // The form permits an omitted Provider list as an empty announcement.
        // A feed must contain a recognized field, even when its value is [].
        Self::from_fields(item, Some(&Value::Array(Vec::new())))
    }

    fn from_fields(item: &Value, default_providers: Option<&Value>) -> Option<Self> {
        let customer_asn = asn(field(
            item,
            &[
                "customerAsn",
                "customer_asn",
                "customerASN",
                "customerAS",
                "customer_as",
                "customer",
                "customerAsid",
                "customer_asid",
                "customerASID",
                "Customer ASN",
            ],
        )?)?;
        let providers = field(
            item,
            &[
                "providerAsns",
                "provider_asns",
                "providerASNs",
                "providers",
                "provider",
                "providerAsSet",
                "provider_as_set",
                "providerSet",
                "Provider ASNs",
            ],
        )
        .or(default_providers)?;
        let provider_asns = match providers {
            Value::Array(items) if items.len() <= MAX_PROVIDER_ASNS => {
                items.iter().map(asn).collect::<Option<Vec<_>>>()?
            }
            Value::String(items) => items
                .split(|ch: char| ch == ',' || ch.is_whitespace())
                .filter(|s| !s.is_empty())
                .take(MAX_PROVIDER_ASNS + 1)
                .map(parse_asn)
                .collect::<Option<Vec<_>>>()?,
            _ => return None,
        };
        if provider_asns.len() > MAX_PROVIDER_ASNS {
            return None;
        }
        let afi_flags = match field(
            item,
            &[
                "afiFlags",
                "afi_flags",
                "afi",
                "addressFamily",
                "address_family",
                "ipType",
                "family",
            ],
        ) {
            None => BOTH_FAMILIES,
            Some(Value::String(text)) if text.is_empty() => BOTH_FAMILIES,
            Some(Value::Array(items)) if !items.is_empty() => items
                .iter()
                .try_fold(0, |flags, item| Some(flags | afi(item)?))?,
            Some(value) => afi(value)?,
        };
        Some(Self {
            customer_asn,
            provider_asns,
            afi_flags,
        })
    }

    pub(super) fn json(&self) -> Value {
        json!({
            "customerAsn": self.customer_asn.to_string(),
            "providerAsns": self.provider_asns, "afiFlags": self.afi_flags
        })
    }
}

impl RouterKey {
    pub(super) fn identity(item: &Value) -> Result<(&str, u32)> {
        let ski = item["ski"].as_str().unwrap_or_default();
        ensure!(
            ski.len() == SKI_BYTES * 2 && ski.bytes().all(|c| c.is_ascii_hexdigit()),
            "SKI 必须是 {SKI_BYTES} 字节十六进制字符串"
        );
        Ok((
            ski,
            asn(&item["asn"]).ok_or_else(|| anyhow!("请输入有效的 ASN"))?,
        ))
    }

    pub(super) fn decode(ski: &str, asn: u32, spki: &str) -> Result<Self> {
        let mut key_id = [0; SKI_BYTES];
        hex::decode_to_slice(ski, &mut key_id)?;
        ensure!(
            !spki.is_empty() && spki.len() <= MAX_SPKI_BYTES * 2,
            "SPKI 长度无效"
        );
        let spki =
            hex::decode(spki).map_err(|_| anyhow!("SPKI 必须是十六进制字符串，长度必须为偶数"))?;
        Ok(Self {
            ski: key_id,
            asn,
            spki,
        })
    }
}
