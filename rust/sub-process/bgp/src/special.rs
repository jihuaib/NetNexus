//! Family-specific form fields for the codec's opaque NLRI variant. The shared
//! codec still owns all BGP framing, UPDATE attributes, MP and Add-Path encoding.
use crate::{
    config::{num_or, number, string},
    route::{hex, hex_bytes, rd, rd_text},
    rules,
};
use anyhow::{bail, ensure, Context as _, Result};
use netnexus_bgp_codec::{
    afi, attr, attr_flags, evpn, extended_community as ext, mpls, mvpn, prefix_sid, qp, safi,
    unreachability, AddressFamily, Attribute, Attributes, Nlri, IPV4_BITS, IPV4_LEN, IPV6_BITS,
    IPV6_LEN, RD_BITS, RD_LEN,
};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv6Addr};

const BITS_PER_BYTE: u8 = u8::BITS as u8;
const MAC_BYTES: usize = 6;
const MAC_BITS: u8 = MAC_BYTES as u8 * BITS_PER_BYTE;
const MAX_VNI: u32 = 0xff_ffff;
const DEFAULT_ROUTE_TYPE: u32 = 1;
const VXLAN_TUNNEL: u8 = 8;
const VXLAN_ENCAPSULATION: [u8; ext::LEN] =
    [ext::OPAQUE, ext::ENCAPSULATION, 0, 0, 0, 0, 0, VXLAN_TUNNEL];
const ES_IMPORT_RT: [u8; ext::HEADER_LEN] = [ext::EVPN, ext::ES_IMPORT];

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
    let addr = rules::increment(addr, rules::address_bits(addr), step, ordinal)?;
    fields[key] = json!(addr);
    Ok(octets(addr))
}

pub fn generate(
    f: AddressFamily,
    c: &Value,
    i: u32,
    v: &mut Value,
    a: &mut Attributes,
    range: Option<&rules::QpRange>,
) -> Result<Nlri> {
    let mut n = Nlri {
        family: f,
        ..Default::default()
    };
    let address_len = if f.afi == afi::IPV4 {
        IPV4_LEN
    } else {
        IPV6_LEN
    };
    let kind: u8 = num_or(&c["routeType"], DEFAULT_ROUTE_TYPE)?.try_into()?;
    if matches!(
        f.safi,
        safi::EVPN | safi::MVPN | safi::LINK_STATE | safi::LINK_STATE_VPN
    ) {
        v["routeType"] = json!(kind);
    }
    let rd_pattern = &c["nlriPatterns"]["rd"];
    if f.safi == safi::MVPN && kind != mvpn::LEAF_AD && rd_pattern["mode"] == "list" {
        let tick = rules::pattern(c, "rd", i, 1)?;
        v["rd"] = rules::list_value(rd_pattern, tick)?.clone();
        ensure!(v["rd"].is_string(), "无效的 MVPN RD");
    } else if v["rd"].is_null() && !c["rd"].is_null() {
        v["rd"] = c["rd"].clone();
    }
    let distinguisher = rd(v["rd"].as_str().unwrap_or("0:0"))?;
    n.raw = match f.safi {
        safi::EVPN => evpn(kind, c, i, v, distinguisher, a)?,
        safi::MVPN => {
            if kind != mvpn::LEAF_AD {
                v["rd"] = json!(rd_text(distinguisher));
            }
            let mut body = if kind == mvpn::LEAF_AD {
                hex_bytes(string(&c["leafRouteKey"]))?
            } else {
                distinguisher.to_vec()
            };
            ensure!(
                (mvpn::INTRA_AS_I_PMSI_AD..=mvpn::SOURCE_TREE_JOIN).contains(&kind),
                "无效的 MVPN 路由类型"
            );
            if kind == mvpn::LEAF_AD {
                v["leafRouteKey"] = c["leafRouteKey"].clone();
            }
            if matches!(
                kind,
                mvpn::INTER_AS_I_PMSI_AD | mvpn::SHARED_TREE_JOIN | mvpn::SOURCE_TREE_JOIN
            ) {
                // Only Inter-AS I-PMSI A-D advances the source AS by default.
                // Join routes advance the multicast group, as in the NLRI preview.
                let pattern = &c["nlriPatterns"]["sourceAs"];
                let default_step =
                    u32::from(kind == mvpn::INTER_AS_I_PMSI_AD || pattern["mode"] == "increment");
                let step = num_or(&pattern["step"], default_step)?;
                let tick = rules::pattern(c, "sourceAs", i, 1)?;
                let source = number(&c["sourceAs"])?
                    .checked_add(step.checked_mul(tick).context("MVPN Source AS 越界")?)
                    .context("MVPN Source AS 越界")?;
                v["sourceAs"] = json!(source);
                body.extend(source.to_be_bytes());
            }
            if matches!(
                kind,
                mvpn::S_PMSI_AD
                    | mvpn::SOURCE_ACTIVE_AD
                    | mvpn::SHARED_TREE_JOIN
                    | mvpn::SOURCE_TREE_JOIN
            ) {
                for key in ["sourceIp", "groupIp"] {
                    let step = u32::from(
                        key == "groupIp" || c["nlriPatterns"][key]["mode"] == "increment",
                    );
                    let ip = field_ip(c, v, key, i, step)?;
                    ensure!(ip.len() == address_len, "MVPN 地址族错误");
                    body.push(octet_len(&ip)? * BITS_PER_BYTE);
                    body.extend(ip);
                }
            }
            if matches!(
                kind,
                mvpn::INTRA_AS_I_PMSI_AD | mvpn::S_PMSI_AD | mvpn::LEAF_AD
            ) {
                let step = u32::from(
                    kind != mvpn::S_PMSI_AD
                        || c["nlriPatterns"]["originatingRouterIp"]["mode"] == "increment",
                );
                body.extend(field_ip(c, v, "originatingRouterIp", i, step)?);
            }
            wrap(kind, body)?
        }
        safi::QP | safi::UNREACHABILITY => {
            let (ip, mask, _) = match range {
                Some(range) => (IpAddr::V6(range.at(i)), IPV6_BITS, 0),
                None => rules::prefix(c, i)?,
            };
            ensure!(
                ip.is_ipv4() == (f.afi == afi::IPV4),
                "路由前缀与地址族不匹配"
            );
            v["ip"] = json!(ip);
            v["mask"] = json!(mask);
            let octets = octets(ip);
            let prefix = &octets[..usize::from(mask).div_ceil(BITS_PER_BYTE.into())];
            if f.safi == safi::QP {
                let mut raw = vec![0];
                if !v["dqpn"].is_null() || c["dqpn"].is_number() {
                    let dqpn = num_or(&v["dqpn"], num_or(&c["dqpn"], 0)?)?;
                    ensure!(dqpn < 1 << qp::MAX_DQPN_BITS, "DQPN 超出范围");
                    raw.extend([qp::DQPN, qp::MAX_DQPN_BITS]);
                    raw.extend(&dqpn.to_be_bytes()[1..]);
                }
                raw.extend([qp::PREFIX, mask]);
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
                        reporter.extend([
                            unreachability::REASON,
                            0,
                            unreachability::REASON_LEN as u8,
                        ]);
                        reporter.extend(u16::try_from(number(&r["reason"])?)?.to_be_bytes());
                    }
                    if !r["timestamp"].is_null() {
                        reporter.extend([
                            unreachability::TIMESTAMP,
                            0,
                            unreachability::TIMESTAMP_LEN as u8,
                        ]);
                        reporter.extend(
                            r["timestamp"]
                                .to_string()
                                .trim_matches('"')
                                .parse::<u64>()?
                                .to_be_bytes(),
                        );
                    }
                    body.push(unreachability::REPORTER);
                    body.extend(u16::try_from(reporter.len())?.to_be_bytes());
                    body.extend(reporter);
                }
                v["reporters"] = c["reporters"].clone();
                let mut raw = u16::try_from(body.len())?.to_be_bytes().to_vec();
                raw.extend(body);
                raw
            }
        }
        safi::LINK_STATE | safi::LINK_STATE_VPN => crate::link_state::encode(
            c,
            i,
            v,
            a,
            if f.safi == safi::LINK_STATE_VPN {
                Some(distinguisher)
            } else {
                None
            },
        )?,
        safi::SR_POLICY => {
            let ip = rules::sr_policy_endpoint(c, i)?;
            v["endpoint"] = json!(ip);
            let endpoint = octets(ip);
            ensure!(endpoint.len() == address_len, "SR Policy 地址族错误");
            const DISTINGUISHER_AND_COLOR: u8 = 2 * size_of::<u32>() as u8;
            let mut body = vec![(octet_len(&endpoint)? + DISTINGUISHER_AND_COLOR) * BITS_PER_BYTE];
            for key in ["distinguisher", "color"] {
                let initial = number(&c[key])?;
                ensure!(
                    key != "color" || initial > 0,
                    "SR Policy Color 必须为正整数"
                );
                let value = u32::try_from(rules::sr_policy_value(
                    c,
                    key,
                    initial.into(),
                    u32::MAX.into(),
                    i,
                )?)?;
                body.extend(value.to_be_bytes());
                v[key] = json!(value);
            }
            body.extend(endpoint);
            if !a.unknown.iter().any(|a| a.code == attr::TUNNEL_ENCAP) {
                policy(a, c)?;
            }
            for key in ["segments", "preference", "weight", "bindingSid"] {
                v[key] = c[key].clone();
            }
            body
        }
        safi::MDT => {
            const MDT_BITS: u8 = RD_BITS + 2 * IPV4_BITS;
            const GROUP_OFFSET: usize = 1 + RD_LEN + IPV4_LEN;
            let mut body = vec![MDT_BITS];
            body.extend(distinguisher);
            body.extend(field_ip(c, v, "originatingRouterIp", i, 1)?);
            body.extend(field_ip(c, v, "groupIp", i, 1)?);
            ensure!(
                body.len() == GROUP_OFFSET + IPV4_LEN
                    && std::net::Ipv4Addr::from(<[u8; IPV4_LEN]>::try_from(&body[GROUP_OFFSET..])?)
                        .is_multicast(),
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
    rd: [u8; RD_LEN],
    a: &mut Attributes,
) -> Result<Vec<u8>> {
    ensure!(
        (evpn::AUTO_DISCOVERY..=evpn::IP_PREFIX).contains(&kind),
        "不支持的 EVPN 类型"
    );
    let mut body = rd.to_vec();
    if kind != evpn::INCLUSIVE_MULTICAST {
        let esi = hex_bytes(string(&c["esi"]))?;
        ensure!(
            esi.len() == evpn::ESI_LEN,
            "ESI 长度必须为 {} 字节",
            evpn::ESI_LEN
        );
        v["esi"] = c["esi"].clone();
        if kind == evpn::ETHERNET_SEGMENT {
            let rt = if string(&c["esImportRt"]).is_empty() {
                esi[1..1 + MAC_BYTES].to_vec()
            } else {
                hex_bytes(string(&c["esImportRt"]))?
            };
            ensure!(
                rt.len() == MAC_BYTES,
                "ES-Import RT 长度必须为 {MAC_BYTES} 字节"
            );
            let mut ext = [0; ext::LEN];
            ext[..ES_IMPORT_RT.len()].copy_from_slice(&ES_IMPORT_RT);
            ext[ext::HEADER_LEN..].copy_from_slice(&rt);
            a.extended_communities.push(ext);
        }
        body.extend(esi);
    }
    if kind != evpn::ETHERNET_SEGMENT {
        let ord = if kind == evpn::AUTO_DISCOVERY {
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
    if kind == evpn::MAC_IP {
        let mac = hex_bytes(string(&c["macAddress"]))?;
        ensure!(mac.len() == MAC_BYTES, "无效的 MAC 地址");
        let mut bytes = [0; size_of::<u64>()];
        bytes[size_of::<u64>() - MAC_BYTES..].copy_from_slice(&mac);
        let ordinal = rules::pattern(c, "macAddress", i, 1)?;
        let addr = u64::from_be_bytes(bytes)
            .checked_add(u64::from(num_or(&c["macStep"], 1)?) * u64::from(ordinal))
            .context("MAC 地址超出范围")?;
        ensure!(addr < 1 << MAC_BITS, "MAC 地址超出范围");
        let bytes = addr.to_be_bytes();
        let mac = &bytes[size_of::<u64>() - MAC_BYTES..];
        body.push(MAC_BITS);
        body.extend(mac);
        v["macAddress"] = json!(mac.iter().map(|n| hex(&[*n])).collect::<Vec<_>>().join(":"));
        if string(&c["ipAddress"]).is_empty() {
            body.push(evpn::NO_IP_BITS);
        } else {
            let ip = field_ip(c, v, "ipAddress", i, step)?;
            body.push(octet_len(&ip)? * BITS_PER_BYTE);
            body.extend(ip);
        }
    }
    if matches!(kind, evpn::INCLUSIVE_MULTICAST | evpn::ETHERNET_SEGMENT) {
        let ip = field_ip(c, v, "originatingRouterIp", i, step)?;
        body.push(octet_len(&ip)? * BITS_PER_BYTE);
        body.extend(ip);
    }
    if kind == evpn::IP_PREFIX {
        let (ip, mask, _) = rules::prefix(c, i)?;
        v["ip"] = json!(ip);
        v["prefix"] = json!(ip);
        v["mask"] = json!(mask);
        body.push(mask);
        body.extend(octets(ip));
        let gw = field_ip(c, v, "gatewayIp", i, 0)?;
        ensure!(
            gw.len() == if ip.is_ipv4() { IPV4_LEN } else { IPV6_LEN },
            "网关地址族错误"
        );
        body.extend(gw);
    }
    let vxlan = c["encapsulationType"] == "vxlan";
    if vxlan {
        a.extended_communities.push(VXLAN_ENCAPSULATION);
    }
    v["encapsulationType"] = c["encapsulationType"].clone();
    if matches!(kind, evpn::AUTO_DISCOVERY | evpn::MAC_IP | evpn::IP_PREFIX) {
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
                label <= if vxlan { MAX_VNI } else { mpls::MAX_LABEL },
                "标签超出范围"
            );
            let encoded = if vxlan {
                label
            } else {
                (label << mpls::LABEL_SHIFT) | u32::from(mpls::BOTTOM_OF_STACK)
            };
            body.extend(&encoded.to_be_bytes()[1..]);
            v[key] = json!(label);
        }
    }
    wrap(kind, body)
}

// SR Policy tunnel sub-TLVs and segment types have separate code spaces.
const SR_POLICY_TUNNEL: u16 = 15;
const SEGMENT_LIST: u8 = 128;
const SEGMENT_WEIGHT: u8 = 9;
const PREFERENCE: u8 = 12;
const MPLS_BINDING_SID: u8 = 13;
const SRV6_BINDING_SID: u8 = 20;
const MPLS_SEGMENT: u8 = 1;
const SRV6_SEGMENT: u8 = 13;
const MPLS_LABEL_SHIFT: u32 = 12;
const DEFAULT_TTL: u32 = u8::MAX as u32;
const FLAGS_AND_RESERVED_BYTES: u8 = 2;
const U32_VALUE_BYTES: u8 = FLAGS_AND_RESERVED_BYTES + size_of::<u32>() as u8;
const SRV6_VALUE_BYTES: u8 = FLAGS_AND_RESERVED_BYTES + IPV6_LEN as u8;

fn sid(value: &Value, binding: bool) -> Result<Vec<u8>> {
    if let Ok(ip) = string(value).parse::<Ipv6Addr>() {
        ensure!(
            !ip.is_multicast() && (binding || !ip.is_unspecified()),
            "无效的 SRv6 SID"
        );
        let mut out = vec![
            if binding {
                SRV6_BINDING_SID
            } else {
                SRV6_SEGMENT
            },
            SRV6_VALUE_BYTES,
            0,
            0,
        ];
        out.extend(ip.octets());
        Ok(out)
    } else {
        let label = number(value)?;
        ensure!(label <= mpls::MAX_LABEL, "无效的 MPLS SID");
        ensure!(
            !binding || label >= crate::route::FIRST_UNRESERVED_LABEL,
            "bindingSid 不能使用保留标签"
        );
        let mut out = vec![
            if binding {
                MPLS_BINDING_SID
            } else {
                MPLS_SEGMENT
            },
            U32_VALUE_BYTES,
            0,
            0,
        ];
        out.extend(
            ((label << MPLS_LABEL_SHIFT) | if binding { 0 } else { DEFAULT_TTL }).to_be_bytes(),
        );
        Ok(out)
    }
}

pub fn policy(a: &mut Attributes, c: &Value) -> Result<()> {
    let mut list = vec![0];
    let mut tunnel = vec![];
    for (key, code, dst) in [
        ("weight", SEGMENT_WEIGHT, &mut list),
        ("preference", PREFERENCE, &mut tunnel),
    ] {
        if !c[key].is_null() && c[key] != "" {
            let value = number(&c[key])?;
            ensure!(key != "weight" || value > 0, "Weight 必须为正整数");
            dst.extend([code, U32_VALUE_BYTES, 0, 0]);
            dst.extend(value.to_be_bytes());
        }
    }
    let entries = c["segments"]
        .as_array()
        .filter(|s| !s.is_empty())
        .context("缺少 SR Policy 段列表")?;
    let mut kind = match c.get("segmentType") {
        None => None,
        Some(t) if t == "mpls" => Some(MPLS_SEGMENT),
        Some(t) if t == "srv6" => Some(SRV6_SEGMENT),
        _ => bail!("segmentType 必须为 mpls 或 srv6"),
    };
    for (i, entry) in entries.iter().enumerate() {
        let encoded = sid(entry, false).with_context(|| format!("无效的 segments.{i}"))?;
        ensure!(
            *kind.get_or_insert(encoded[0]) == encoded[0],
            "segments.{i} 与段列表类型不一致"
        );
        list.extend(encoded);
    }
    if !c["bindingSid"].is_null() && c["bindingSid"] != "" {
        tunnel.extend(sid(&c["bindingSid"], true).context("无效的 bindingSid")?);
    }
    tunnel.push(SEGMENT_LIST);
    tunnel.extend(u16::try_from(list.len())?.to_be_bytes());
    tunnel.extend(list);
    let mut value = SR_POLICY_TUNNEL.to_be_bytes().to_vec();
    value.extend(u16::try_from(tunnel.len())?.to_be_bytes());
    value.extend(tunnel);
    a.unknown.push(Attribute {
        code: attr::TUNNEL_ENCAP,
        flags: attr_flags::OPTIONAL_TRANSITIVE,
        value,
    });
    Ok(())
}

pub fn srv6(a: &mut Attributes, ty: &str, r: &Value, sid: &str) -> Result<()> {
    const SERVICE_LENGTH: u8 = 34;
    const SID_INFO_LENGTH: u8 = 30;
    const STRUCTURE_LENGTH: u8 = 6;
    const DEFAULT_ENDPOINT_BEHAVIOR: u32 = 19;
    const DEFAULT_BLOCK_BITS: u32 = 48;
    const DEFAULT_NODE_BITS: u32 = 16;
    const DEFAULT_FUNCTION_BITS: u32 = 16;
    let service = if ty == "srv6L2" {
        prefix_sid::SRV6_L2_SERVICE
    } else {
        prefix_sid::SRV6_L3_SERVICE
    };
    let mut value = vec![
        service,
        0,
        SERVICE_LENGTH,
        0,
        prefix_sid::SID_INFO,
        0,
        SID_INFO_LENGTH,
        0,
    ];
    value.extend(sid.parse::<Ipv6Addr>()?.octets());
    value.push(0);
    value.extend(
        u16::try_from(num_or(&r["endpointBehavior"], DEFAULT_ENDPOINT_BEHAVIOR)?)?.to_be_bytes(),
    );
    value.extend([0, prefix_sid::SID_STRUCTURE, 0, STRUCTURE_LENGTH]);
    for (field, default) in [
        ("locatorBlockLength", DEFAULT_BLOCK_BITS),
        ("locatorNodeLength", DEFAULT_NODE_BITS),
        ("functionLength", DEFAULT_FUNCTION_BITS),
        ("argumentLength", 0),
        ("transpositionLength", 0),
        ("transpositionOffset", 0),
    ] {
        value.push(num_or(&r[field], default)?.try_into()?);
    }
    if let Some(attr) = a.unknown.iter_mut().find(|a| a.code == attr::PREFIX_SID) {
        attr.value.extend(value);
    } else {
        a.unknown.push(Attribute {
            code: attr::PREFIX_SID,
            flags: attr_flags::OPTIONAL_TRANSITIVE,
            value,
        });
    }
    Ok(())
}
