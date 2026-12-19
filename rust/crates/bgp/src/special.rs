//! Family-specific form fields for the codec's opaque NLRI variant. The shared
//! codec still owns all BGP framing, UPDATE attributes, MP and Add-Path encoding.
use crate::{
    config::{num_or, number, string},
    route::{hex, hex_bytes, rd},
    rules,
};
use anyhow::{bail, ensure, Context as _, Result};
use netnexus_bgp_codec::{AddressFamily, Attribute, Attributes, Nlri};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv6Addr};

pub(super) fn octets(ip: IpAddr) -> Vec<u8> {
    match ip {
        IpAddr::V4(v) => v.octets().to_vec(),
        IpAddr::V6(v) => v.octets().to_vec(),
    }
}
fn octet_len(v: &[u8]) -> Result<u8> {
    Ok(v.len().try_into()?)
}
fn wrap(kind: u8, data: Vec<u8>) -> Result<Vec<u8>> {
    let mut raw = vec![kind, octet_len(&data)?];
    raw.extend(data);
    Ok(raw)
}
fn field_ip(c: &Value, fields: &mut Value, key: &str, index: u32, step: u32) -> Result<Vec<u8>> {
    let addr: IpAddr = string(&c[key])
        .parse()
        .with_context(|| format!("无效的 {key}"))?;
    let ordinal = rules::pattern(c, key, index, 1)?;
    let step = num_or(&c["nlriPatterns"][key]["step"], step)?;
    let addr = rules::increment(addr, if addr.is_ipv4() { 32 } else { 128 }, step, ordinal)?;
    fields[key] = json!(addr);
    Ok(octets(addr))
}

pub fn generate(
    f: AddressFamily,
    c: &Value,
    i: u32,
    v: &mut Value,
    a: &mut Attributes,
) -> Result<Nlri> {
    let mut n = Nlri {
        family: f,
        ..Default::default()
    };
    let id = f.app_id();
    let kind: u8 = num_or(&c["routeType"], 1)?.try_into()?;
    if matches!(id, 3 | 6 | 7 | 14 | 15) {
        v["routeType"] = json!(kind);
    }
    if v["rd"].is_null() && !c["rd"].is_null() {
        v["rd"] = c["rd"].clone();
    }
    let distinguisher = rd(v["rd"].as_str().unwrap_or("0:0"))?;
    n.raw = match id {
        3 => evpn(kind, c, i, v, distinguisher, a)?,
        6 | 7 => {
            let mut body = if kind == 4 {
                hex_bytes(string(&c["leafRouteKey"]))?
            } else {
                distinguisher.to_vec()
            };
            ensure!((1..=7).contains(&kind), "无效的 MVPN 路由类型");
            if kind == 4 {
                v["leafRouteKey"] = c["leafRouteKey"].clone();
            }
            if matches!(kind, 2 | 6 | 7) {
                let source = number(&c["sourceAs"])?;
                v["sourceAs"] = json!(source);
                body.extend(source.to_be_bytes());
            }
            if matches!(kind, 3 | 5 | 6 | 7) {
                for key in ["sourceIp", "groupIp"] {
                    let ip = field_ip(c, v, key, i, 1)?;
                    ensure!(ip.len() == if id == 6 { 4 } else { 16 }, "MVPN 地址族错误");
                    body.push(octet_len(&ip)? * 8);
                    body.extend(ip);
                }
            }
            if matches!(kind, 1 | 3 | 4) {
                body.extend(field_ip(c, v, "originatingRouterIp", i, 1)?);
            }
            wrap(kind, body)?
        }
        8 | 9 | 21 | 22 => {
            let (ip, mask, _) = rules::prefix(c, i)?;
            ensure!(ip.is_ipv4() == (f.afi == 1), "路由前缀与地址族不匹配");
            v["ip"] = json!(ip);
            v["mask"] = json!(mask);
            let octets = octets(ip);
            let prefix = &octets[..usize::from(mask).div_ceil(8)];
            if matches!(id, 8 | 9) {
                let mut raw = vec![0];
                if !v["dqpn"].is_null() || c["dqpn"].is_number() {
                    let dqpn = num_or(&v["dqpn"], num_or(&c["dqpn"], 0)?)?;
                    ensure!(dqpn <= 0xffffff, "DQPN 超出范围");
                    raw.extend([1, 24]);
                    raw.extend(&dqpn.to_be_bytes()[1..]);
                }
                raw.extend([2, mask]);
                raw.extend(prefix);
                raw[0] = octet_len(&raw)? - 1;
                raw
            } else {
                let mut body = vec![mask];
                body.extend(prefix);
                for r in c["reporters"].as_array().context("缺少 Reporter")? {
                    let mut reporter = string(&r["routerId"])
                        .parse::<std::net::Ipv4Addr>()?
                        .octets()
                        .to_vec();
                    reporter.extend(number(&r["asn"])?.to_be_bytes());
                    if !r["reason"].is_null() {
                        reporter.extend([1, 0, 2]);
                        reporter.extend(u16::try_from(number(&r["reason"])?)?.to_be_bytes());
                    }
                    if !r["timestamp"].is_null() {
                        reporter.extend([2, 0, 8]);
                        reporter.extend(
                            r["timestamp"]
                                .to_string()
                                .trim_matches('"')
                                .parse::<u64>()?
                                .to_be_bytes(),
                        );
                    }
                    body.push(1);
                    body.extend(u16::try_from(reporter.len())?.to_be_bytes());
                    body.extend(reporter);
                }
                v["reporters"] = c["reporters"].clone();
                let mut raw = u16::try_from(body.len())?.to_be_bytes().to_vec();
                raw.extend(body);
                raw
            }
        }
        14 | 15 => crate::link_state::encode(
            c,
            i,
            v,
            a,
            if id == 15 { Some(distinguisher) } else { None },
        )?,
        18 | 19 => {
            let endpoint = field_ip(c, v, "endpoint", i, 1)?;
            ensure!(
                endpoint.len() == if id == 19 { 4 } else { 16 },
                "SR Policy 地址族错误"
            );
            let mut body = vec![(octet_len(&endpoint)? + 8) * 8];
            for key in ["distinguisher", "color"] {
                let value = number(&c[key])?;
                body.extend(value.to_be_bytes());
                v[key] = json!(value);
            }
            body.extend(endpoint);
            if !a.unknown.iter().any(|a| a.code == 23) {
                policy(a, c)?;
            }
            for key in ["segments", "preference", "weight", "bindingSid"] {
                v[key] = c[key].clone();
            }
            body
        }
        20 => {
            let mut body = vec![128];
            body.extend(distinguisher);
            body.extend(field_ip(c, v, "originatingRouterIp", i, 1)?);
            body.extend(field_ip(c, v, "groupIp", i, 1)?);
            ensure!(
                body.len() == 17 && (224..=239).contains(&body[13]),
                "无效的 MDT 地址"
            );
            body
        }
        _ => bail!("该地址族尚不支持生成路由"),
    };
    Ok(n)
}

fn evpn(
    kind: u8,
    c: &Value,
    i: u32,
    v: &mut Value,
    rd: [u8; 8],
    a: &mut Attributes,
) -> Result<Vec<u8>> {
    ensure!((1..=5).contains(&kind), "不支持的 EVPN 类型");
    let mut body = rd.to_vec();
    if kind != 3 {
        let esi = hex_bytes(string(&c["esi"]))?;
        ensure!(esi.len() == 10, "ESI 长度必须为 10 字节");
        v["esi"] = c["esi"].clone();
        if kind == 4 {
            let rt = if string(&c["esImportRt"]).is_empty() {
                esi[1..7].to_vec()
            } else {
                hex_bytes(string(&c["esImportRt"]))?
            };
            ensure!(rt.len() == 6, "ES-Import RT 长度必须为 6 字节");
            let mut ext = [6, 2, 0, 0, 0, 0, 0, 0];
            ext[2..].copy_from_slice(&rt);
            a.extended_communities.push(ext);
        }
        body.extend(esi);
    }
    if kind != 4 {
        let ord = if kind == 1 {
            rules::pattern(c, "ethernetTagId", i, 1)?
        } else {
            0
        };
        let tag = num_or(&c["ethernetTagId"], 0)?
            .checked_add(
                num_or(&c["ethernetTagStep"], 1)?
                    .checked_mul(ord)
                    .context("Tag 超出范围")?,
            )
            .context("Tag 超出范围")?;
        body.extend(tag.to_be_bytes());
        v["ethernetTagId"] = json!(tag);
    }
    let step = num_or(&c["ipStep"], 1)?;
    if kind == 2 {
        let mac = hex_bytes(string(&c["macAddress"]))?;
        ensure!(mac.len() == 6, "无效的 MAC 地址");
        let mut bytes = [0; 8];
        bytes[2..].copy_from_slice(&mac);
        let ordinal = rules::pattern(c, "macAddress", i, 1)?;
        let addr = u64::from_be_bytes(bytes)
            .checked_add(u64::from(num_or(&c["macStep"], 1)?) * u64::from(ordinal))
            .context("MAC 地址超出范围")?;
        ensure!(addr < 1 << 48, "MAC 地址超出范围");
        let bytes = addr.to_be_bytes();
        let mac = &bytes[2..];
        body.push(48);
        body.extend(mac);
        v["macAddress"] = json!(mac.iter().map(|n| hex(&[*n])).collect::<Vec<_>>().join(":"));
        if string(&c["ipAddress"]).is_empty() {
            body.push(0);
        } else {
            let ip = field_ip(c, v, "ipAddress", i, step)?;
            body.push(octet_len(&ip)? * 8);
            body.extend(ip);
        }
    }
    if matches!(kind, 3 | 4) {
        let ip = field_ip(c, v, "originatingRouterIp", i, step)?;
        body.push(octet_len(&ip)? * 8);
        body.extend(ip);
    }
    if kind == 5 {
        let (ip, mask, _) = rules::prefix(c, i)?;
        v["ip"] = json!(ip);
        v["prefix"] = json!(ip);
        v["mask"] = json!(mask);
        body.push(mask);
        body.extend(octets(ip));
        let gw = field_ip(c, v, "gatewayIp", i, 0)?;
        ensure!(
            gw.len() == if ip.is_ipv4() { 4 } else { 16 },
            "网关地址族错误"
        );
        body.extend(gw);
    }
    let vxlan = c["encapsulationType"] == "vxlan";
    if vxlan {
        a.extended_communities.push([3, 12, 0, 0, 0, 0, 0, 8]);
    }
    v["encapsulationType"] = c["encapsulationType"].clone();
    if matches!(kind, 1 | 2 | 5) {
        let labels = if vxlan {
            ["vni", "vni2"]
        } else {
            ["label", "label2"]
        };
        for (j, key) in labels.into_iter().enumerate() {
            if j > 0 && v[key].is_null() {
                continue;
            }
            let label = num_or(&v[key], 0)?;
            ensure!(
                label <= if vxlan { 0xffffff } else { 0xfffff },
                "标签超出范围"
            );
            let encoded = if vxlan { label } else { (label << 4) | 1 };
            body.extend(&encoded.to_be_bytes()[1..]);
            v[key] = json!(label);
        }
    }
    wrap(kind, body)
}

fn sid(value: &Value, binding: bool) -> Result<Vec<u8>> {
    if let Ok(ip) = string(value).parse::<Ipv6Addr>() {
        let mut out = vec![if binding { 20 } else { 13 }, 18, 0, 0];
        out.extend(ip.octets());
        Ok(out)
    } else {
        let label = number(value)?;
        ensure!(label <= 0xfffff, "无效的 MPLS SID");
        let mut out = vec![if binding { 13 } else { 1 }, 6, 0, 0];
        out.extend(((label << 12) | if binding { 0 } else { 255 }).to_be_bytes());
        Ok(out)
    }
}

pub fn policy(a: &mut Attributes, c: &Value) -> Result<()> {
    let mut list = vec![0];
    let mut tunnel = vec![];
    for (key, code, dst) in [("weight", 9, &mut list), ("preference", 12, &mut tunnel)] {
        if !c[key].is_null() && c[key] != "" {
            dst.extend([code, 6, 0, 0]);
            dst.extend(number(&c[key])?.to_be_bytes());
        }
    }
    for entry in c["segments"].as_array().context("缺少 SR Policy 段列表")? {
        list.extend(sid(entry, false)?);
    }
    if !c["bindingSid"].is_null() && c["bindingSid"] != "" {
        tunnel.extend(sid(&c["bindingSid"], true)?);
    }
    tunnel.push(128);
    tunnel.extend(u16::try_from(list.len())?.to_be_bytes());
    tunnel.extend(list);
    let mut value = vec![0, 15];
    value.extend(u16::try_from(tunnel.len())?.to_be_bytes());
    value.extend(tunnel);
    a.unknown.push(Attribute {
        code: 23,
        flags: 0xc0,
        value,
    });
    Ok(())
}

pub fn srv6(a: &mut Attributes, ty: &str, r: &Value, sid: &str) -> Result<()> {
    let mut value = vec![if ty == "srv6L2" { 6 } else { 5 }, 0, 34, 0, 1, 0, 30, 0];
    value.extend(sid.parse::<Ipv6Addr>()?.octets());
    value.push(0);
    value.extend(u16::try_from(num_or(&r["endpointBehavior"], 19)?)?.to_be_bytes());
    value.extend([0, 1, 0, 6]);
    for (field, default) in [
        ("locatorBlockLength", 48),
        ("locatorNodeLength", 16),
        ("functionLength", 16),
        ("argumentLength", 0),
        ("transpositionLength", 0),
        ("transpositionOffset", 0),
    ] {
        value.push(num_or(&r[field], default)?.try_into()?);
    }
    if let Some(attr) = a.unknown.iter_mut().find(|a| a.code == 40) {
        attr.value.extend(value);
    } else {
        a.unknown.push(Attribute {
            code: 40,
            flags: 0xc0,
            value,
        });
    }
    Ok(())
}
