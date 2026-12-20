//! Convert the workspace route model to the shared codec's typed NLRI and
//! attributes. Route identity excludes path attributes, e.g. a new MPLS label
//! replaces a path rather than creating a second prefix.
mod random_path;

use crate::{
    config::{
        family, family_id, is_prefix_family, num_or, number, string, Config, PeerType,
        DEFAULT_LOCAL_PREF, MAX_BATCH_ROUTES,
    },
    rules, special,
};
use anyhow::{bail, ensure, Context as _, Result};
use netnexus_bgp_codec::{
    afi, attr, attr_flags, encode_attributes, encode_nlri, extended_community as ext, origin,
    rd_type, safi, segment, unreachability, AsSegment, Attribute, Attributes, Context, Nlri,
    Origin, RD_LEN,
};
use serde_json::{json, Value};
use std::{fmt::Write, net::Ipv4Addr};

// Reserve space for the UPDATE envelope and attributes added on export.
const MAX_ROUTE_BYTES: usize = 4_000;
pub(super) const FIRST_UNRESERVED_LABEL: u32 = 16;
const HEX_DIGITS_PER_BYTE: usize = 2;
pub(crate) const HEX_RADIX: u32 = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportPolicy {
    pub prepend: bool,
    /// A configured tree can omit the hop entirely. An automatic hop instead
    /// needs the local session address, which is only known at export time.
    pub omit_next_hop: bool,
}

pub type Wire = (Nlri, Attributes, bool, ExportPolicy);
pub struct Route {
    pub nlri: Nlri,
    pub attributes: Attributes,
    /// Only fields supplied by generation rules or the importer.
    /// The common display fields are reconstructed on read.
    pub overrides: Value,
    pub mp_reach: bool,
    pub export: ExportPolicy,
}

pub fn hex(bytes: &[u8]) -> String {
    let mut dst = String::with_capacity(bytes.len() * HEX_DIGITS_PER_BYTE);
    for b in bytes {
        let _ = write!(&mut dst, "{b:02x}");
    }
    dst
}

pub fn hex_bytes(s: &str) -> Result<Vec<u8>> {
    let input: String = s
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !matches!(c, ':' | '-'))
        .collect();
    ensure!(
        input.is_ascii() && input.len().is_multiple_of(HEX_DIGITS_PER_BYTE),
        "无效的十六进制"
    );
    (0..input.len())
        .step_by(HEX_DIGITS_PER_BYTE)
        .map(|i| {
            Ok(u8::from_str_radix(
                &input[i..i + HEX_DIGITS_PER_BYTE],
                HEX_RADIX,
            )?)
        })
        .collect()
}

pub fn rd(s: &str) -> Result<[u8; RD_LEN]> {
    let (a, b) = s.split_once(':').context("无效的 RD 或扩展团体")?;
    let mut bytes = [0; RD_LEN];
    let (kind, value) = bytes.split_at_mut(size_of::<u16>());
    if let Ok(ip) = a.parse::<Ipv4Addr>() {
        kind[1] = rd_type::IPV4;
        let (admin, local) = value.split_at_mut(size_of::<u32>());
        admin.copy_from_slice(&ip.octets());
        local.copy_from_slice(&b.parse::<u16>()?.to_be_bytes());
    } else if let Ok(asn) = a.parse::<u16>() {
        kind[1] = rd_type::TWO_OCTET_AS;
        let (admin, local) = value.split_at_mut(size_of::<u16>());
        admin.copy_from_slice(&asn.to_be_bytes());
        local.copy_from_slice(&b.parse::<u32>()?.to_be_bytes());
    } else {
        kind[1] = rd_type::FOUR_OCTET_AS;
        let (admin, local) = value.split_at_mut(size_of::<u32>());
        admin.copy_from_slice(&a.parse::<u32>()?.to_be_bytes());
        local.copy_from_slice(&b.parse::<u16>()?.to_be_bytes());
    }
    Ok(bytes)
}

pub(super) fn rd_text(bytes: [u8; RD_LEN]) -> String {
    let [_, kind, a, b, c, d, e, f] = bytes;
    let large = u32::from_be_bytes([a, b, c, d]);
    let tail = u16::from_be_bytes([e, f]);
    match kind {
        rd_type::TWO_OCTET_AS => format!(
            "{}:{}",
            u16::from_be_bytes([a, b]),
            u32::from_be_bytes([c, d, e, f])
        ),
        rd_type::IPV4 => format!("{}:{tail}", Ipv4Addr::from(large)),
        rd_type::FOUR_OCTET_AS => format!("{large}:{tail}"),
        _ => hex(&bytes),
    }
}

fn extension(s: &str) -> Result<[u8; ext::LEN]> {
    if let Some(raw) = s.strip_prefix("hex:") {
        return hex_bytes(raw)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("扩展团体长度必须为 8 字节"));
    }
    let (kind, s) = if let Some(s) = s.strip_prefix("soo:") {
        (ext::SITE_OF_ORIGIN, s)
    } else {
        (ext::ROUTE_TARGET, s.strip_prefix("rt:").unwrap_or(s))
    };
    let mut result = rd(s)?;
    result[0] = result[1];
    result[1] = kind;
    Ok(result)
}

fn extension_text(bytes: &[u8; ext::LEN]) -> String {
    if matches!(bytes[0], ext::AS2 | ext::IPV4 | ext::AS4)
        && matches!(bytes[1], ext::ROUTE_TARGET | ext::SITE_OF_ORIGIN)
    {
        let mut rd = *bytes;
        rd[1] = bytes[0];
        rd[0] = 0;
        return format!(
            "{}:{}",
            if bytes[1] == ext::ROUTE_TARGET {
                "rt"
            } else {
                "soo"
            },
            rd_text(rd)
        );
    }
    format!("hex:{}", hex(bytes))
}

// Unreachability identifies a prefix, not a set of Reporter TLVs. Withdrawals
// omit the reporters, and changing them must replace the same route.
pub fn withdrawal(n: &Nlri) -> Nlri {
    let mut wire = n.clone();
    if n.family.safi == safi::UNREACHABILITY && n.raw.len() >= unreachability::PREFIX_OFFSET {
        let mask = n.raw[unreachability::PREFIX_LENGTH_OFFSET];
        let size = 1 + usize::from(mask).div_ceil(u8::BITS as usize);
        let end = unreachability::PREFIX_LENGTH_OFFSET + size;
        if wire.raw.len() >= end {
            wire.raw.truncate(end);
            wire.raw[..unreachability::PREFIX_LENGTH_OFFSET]
                .copy_from_slice(&(size as u16).to_be_bytes());
        }
    }
    wire
}

pub fn route_key(n: &Nlri) -> String {
    if n.prefix.is_some() {
        format!(
            "{}|{}|{}",
            n.rd.map(rd_text).unwrap_or_default(),
            n.path_id.unwrap_or(0),
            n
        )
    } else if n.family.safi == safi::UNREACHABILITY {
        hex(&withdrawal(n).raw)
    } else {
        hex(&n.raw)
    }
}

impl Route {
    pub fn lookup(id: u8, v: &Value) -> Result<String> {
        if let Some(s) = v["routeKey"].as_str() {
            return Ok(s.to_owned());
        }
        if let Some(s) = v["rawNlri"].as_str() {
            return Ok(route_key(&Nlri {
                family: family(id)?,
                raw: hex_bytes(s)?,
                ..Default::default()
            }));
        }
        let (ip, mask, path) = rules::prefix(v, 0)?;
        let mut n = Nlri::ip(ip, mask)?;
        n.family = family(id)?;
        n.path_id = Some(path);
        if n.family.safi == safi::VPN_UNICAST {
            n.rd = Some(rd(string(&v["rd"]))?);
        }
        Ok(route_key(&n))
    }

    pub fn describe(n: &Nlri, a: &Attributes) -> Value {
        let origin = a.origin.map(|o| o as u8);
        let ext: Vec<_> = a.extended_communities.iter().map(extension_text).collect();
        let rt = ext
            .iter()
            .filter_map(|v| v.strip_prefix("rt:"))
            .collect::<Vec<_>>()
            .join(" ");
        let communities: Vec<_> = a
            .communities
            .iter()
            .map(|c| format!("{}:{}", c >> u16::BITS, c & u32::from(u16::MAX)))
            .collect();
        let large: Vec<_> = a
            .large_communities
            .iter()
            .map(|[x, y, z]| format!("{x}:{y}:{z}"))
            .collect();
        let mut v = json!({
            "addressFamily": n.family.app_id(),
            "routeKey": route_key(n),
            "asPath": a.as_path.iter().map(u32::to_string).collect::<Vec<_>>().join(" "),
            "origin": origin,
            "med": a.med,
            "localPref": a.local_pref,
            "nextHop": a.next_hop.map(|ip| ip.to_string()).unwrap_or_default(),
            "communities": communities,
            "extendedCommunities": ext,
            "rt": rt,
            "customAttr": "",
            "largeCommunities": large,
            "pathId": n.path_id.unwrap_or(0)
        });
        if n.family.safi != safi::QP {
            v["rd"] = json!(n.rd.map(rd_text).unwrap_or_else(|| "0:0".into()));
        }
        if let Some((ip, len)) = n.prefix {
            v["ip"] = json!(ip);
            v["mask"] = json!(len);
        }
        if let Some(label) = n.labels.first() {
            v["label"] = json!(label);
        }
        if !n.raw.is_empty() {
            v["rawNlri"] = json!(hex(&n.raw));
            v["prefix"] = json!(n.display_prefix());
            if let Some(kind) = n.route_type() {
                v["routeType"] = json!(kind);
            }
            if let Some(detail) = n.detail() {
                if let Value::Object(fields) = json!(detail) {
                    v.as_object_mut().unwrap().extend(fields);
                }
            }
        }
        v
    }

    pub fn imported(nlri: Nlri, attributes: Attributes) -> Self {
        Self {
            nlri,
            attributes,
            overrides: json!({}),
            mp_reach: false,
            export: ExportPolicy {
                prepend: true,
                ..Default::default()
            },
        }
    }
}

fn words(v: &Value) -> Vec<String> {
    match v {
        Value::Array(values) => values.iter().flat_map(words).collect(),
        Value::Number(n) => vec![n.to_string()],
        _ => string(v)
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
    }
}

fn asn(v: &str) -> Result<u32> {
    Ok(if let Some((a, b)) = v.split_once('.') {
        u32::from(a.parse::<u16>()?) << u16::BITS | u32::from(b.parse::<u16>()?)
    } else {
        v.parse()?
    })
}

fn append_segment(a: &mut Attributes, kind: u8, value: &Value) -> Result<()> {
    ensure!(
        (segment::SET..=segment::CONFED_SET).contains(&kind),
        "无效的 AS 路径段类型"
    );
    let numbers = words(value)
        .iter()
        .map(|item| asn(item))
        .collect::<Result<Vec<_>>>()?;
    a.as_path.extend_from_slice(&numbers);
    for chunk in numbers.chunks(segment::MAX_ASNS) {
        a.segments.push(AsSegment {
            kind,
            asns: chunk.to_vec(),
        });
    }
    Ok(())
}

fn apply_attr(a: &mut Attributes, key: &str, val: &Value, r: &Value, index: u32) -> Result<()> {
    if val.is_null() && key != "asPath" {
        return Ok(());
    }
    match key {
        "origin" => {
            let name = string(val);
            let code = if name.eq_ignore_ascii_case("IGP") {
                origin::IGP
            } else if name.eq_ignore_ascii_case("EGP") {
                origin::EGP
            } else if name.eq_ignore_ascii_case("INCOMPLETE") {
                origin::INCOMPLETE
            } else {
                u8::try_from(number(val)?)?
            };
            a.origin = Some(match code {
                origin::IGP => Origin::Igp,
                origin::EGP => Origin::Egp,
                origin::INCOMPLETE => Origin::Incomplete,
                _ => bail!("无效的 ORIGIN"),
            })
        }
        "asPath" => {
            if let Some(segments) = r["segments"].as_array().filter(|v| !v.is_empty()) {
                for seg in segments {
                    let ty = num_or(
                        &seg["segmentType"],
                        num_or(&seg["type"], segment::SEQUENCE.into())
                            .unwrap_or(segment::SEQUENCE.into()),
                    )?
                    .try_into()?;
                    let value = if seg["asNumbers"].is_array() {
                        seg["asNumbers"].clone()
                    } else {
                        rules::value(seg, index)?
                    };
                    append_segment(a, ty, &value)?;
                }
            } else {
                append_segment(
                    a,
                    num_or(&r["segmentType"], segment::SEQUENCE.into())?.try_into()?,
                    val,
                )?;
            }
        }
        "med" => a.med = Some(number(val)?),
        "localPref" => a.local_pref = Some(number(val)?),
        "nextHop" | "mpNextHop" if !string(val).is_empty() => {
            a.next_hop = Some(string(val).parse()?)
        }
        "nextHop" | "mpNextHop" => {}
        "communities" => {
            for word in words(val) {
                let n = match word.split_once(':') {
                    Some((a, b)) => {
                        u32::from(a.parse::<u16>()?) << u16::BITS | u32::from(b.parse::<u16>()?)
                    }
                    None => word.parse()?,
                };
                a.communities.push(n);
            }
        }
        "rt" | "extendedCommunities" => {
            for word in words(val) {
                a.extended_communities.push(extension(&word)?);
            }
        }
        "largeCommunities" => {
            for word in words(val) {
                let parts = word
                    .split(':')
                    .map(str::parse)
                    .collect::<Result<Vec<u32>, _>>()?;
                a.large_communities.push(
                    parts
                        .try_into()
                        .map_err(|_| anyhow::anyhow!("无效的大型团体属性"))?,
                );
            }
        }
        "atomicAggregate" => a.atomic_aggregate = val == true,
        "aggregator" => a.aggregator = Some((number(&val["as"])?, string(&val["ip"]).parse()?)),
        "originatorId" => a.originator_id = Some(string(val).parse()?),
        "clusterList" => {
            for ip in words(val) {
                a.cluster_list.push(ip.parse()?);
            }
        }
        "custom" => {
            let code = number(&r["typeCode"])?.try_into()?;
            let flags = number(&r["flags"])?.try_into()?;
            ensure!(
                flags & attr_flags::OPTIONAL != 0
                    && !matches!(
                        code,
                        attr::ORIGIN
                            | attr::AS_PATH
                            | attr::NEXT_HOP
                            | attr::MP_REACH
                            | attr::MP_UNREACH
                    ),
                "不能以自定义属性覆盖必要路径属性"
            );
            a.unknown.push(Attribute {
                flags,
                code,
                value: hex_bytes(string(val))?,
            });
        }
        "srPolicy" => special::policy(a, val)?,
        "srv6" | "srv6L2" | "srv6L3" => special::srv6(a, key, r, string(val))?,
        _ => bail!("不支持的路径属性 {key}"),
    }
    Ok(())
}

fn attributes(c: &Value, index: u32, fields: &mut Value) -> Result<(Attributes, bool)> {
    let mut a = Attributes {
        origin: Some(Origin::Igp),
        ..Default::default()
    };
    let mut prepend = c["prependLocalAs"] != false;
    if let Some(rules) = c["attributeRules"].as_array() {
        let mut entries = vec![];
        for r in rules {
            let ty = string(&r["type"]);
            let val = rules::value(r, index)?;
            if ty == "asPath" {
                prepend = r["prependLocalAs"] != false;
            }
            if ty == "med" && a.med.is_some() {
                // The simulator allows repeated MED rules. Keep the first in
                // the typed slot and emit subsequent values in input order.
                // The flat route view shows the last configured value.
                let med = number(&val)?;
                a.unknown.push(Attribute {
                    flags: attr_flags::OPTIONAL,
                    code: attr::MED,
                    value: med.to_be_bytes().to_vec(),
                });
                fields["med"] = json!(med);
            } else {
                apply_attr(&mut a, ty, &val, r, index)?;
            }
            let mut entry = json!({"type": ty, "value": val, "ruleId": r["id"]});
            if ty == "origin" {
                entry["value"] = json!(a.origin.map(|o| o as u8));
            }
            if ty == "asPath" && !a.segments.is_empty() {
                entry["segments"] = json!(a
                    .segments
                    .iter()
                    .map(|s| json!({"type": s.kind, "asNumbers": s.asns}))
                    .collect::<Vec<_>>());
                entry["value"] = json!(a
                    .as_path
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(" "));
            }
            if ty == "custom" {
                entry["flags"] = r["flags"].clone();
                entry["typeCode"] = r["typeCode"].clone();
            }
            entries.push(entry);
        }
        fields["pathAttributes"] = Value::Array(entries);
    } else {
        let random_path = random_path::generate(c, fastrand::f64)?;
        if !random_path.is_empty() {
            a.as_path = random_path;
            a.segments.push(AsSegment {
                kind: segment::SEQUENCE,
                asns: a.as_path.clone(),
            });
        }
        // Legacy flat configurations always carry MED and LOCAL_PREF defaults.
        a.med = Some(0);
        a.local_pref = Some(DEFAULT_LOCAL_PREF);
        for k in [
            "origin",
            "med",
            "localPref",
            "asPath",
            "nextHop",
            "communities",
            "rt",
            "extendedCommunities",
            "largeCommunities",
            "atomicAggregate",
            "aggregator",
            "originatorId",
            "clusterList",
        ] {
            if k == "asPath" && !a.as_path.is_empty() {
                continue;
            }
            if !c[k].is_null() && c[k] != "" {
                apply_attr(&mut a, k, &c[k], c, index)?;
            }
        }
    }
    Ok((a, prepend))
}

pub fn generate(id: u8, c: &Value) -> Result<impl Iterator<Item = Result<Route>> + '_> {
    generate_for(id, c, None)
}

pub fn generate_for<'a>(
    id: u8,
    c: &'a Value,
    speaker: Option<&'a Config>,
) -> Result<impl Iterator<Item = Result<Route>> + 'a> {
    let list = c["routes"].as_array();
    let count = if let Some(list) = list {
        list.len().try_into()?
    } else {
        num_or(&c["count"], 1)?
    };
    ensure!(
        (1..=MAX_BATCH_ROUTES).contains(&count),
        "每批路由数量必须为 1–1000000"
    );
    let family = family(id)?;
    let range = if family.safi == safi::QP {
        rules::QpRange::parse(c, family.afi == afi::IPV6, count)?
    } else {
        None
    };
    let base = list.map(|_| {
        let mut base = c.clone();
        if let Some(map) = base.as_object_mut() {
            map.remove("routes");
        }
        base
    });
    Ok((0..count).map(move |i| {
        if let (Some(list), Some(base)) = (list, base.as_ref()) {
            let mut item = base.clone();
            let map = item.as_object_mut().context("路由配置必须为对象")?;
            map.extend(
                list[i as usize]
                    .as_object()
                    .context("路由格式错误")?
                    .clone(),
            );
            build(id, &item, 0, None, speaker)
        } else {
            build(id, c, i, range.as_ref(), speaker)
        }
    }))
}

fn build(
    id: u8,
    c: &Value,
    index: u32,
    range: Option<&rules::QpRange>,
    speaker: Option<&Config>,
) -> Result<Route> {
    let f = family(id)?;
    let mut fields = json!({});
    let (mut a, prepend) = attributes(c, index, &mut fields)?;
    if (f.safi == safi::SR_POLICY || id == family_id::IPV6_UNICAST)
        && !string(&c["mpNextHop"]).is_empty()
    {
        a.next_hop = Some(string(&c["mpNextHop"]).parse()?);
        fields["mpNextHop"] = json!(a.next_hop);
    }
    if f.safi == safi::QP {
        fields["dqpn"] = c["dqpn"].clone();
        fields["mpNextHop"] = Value::Null;
        if !c["startDqpn"].is_null() && !c["nlriRules"].is_array() && c["dqpn"].is_null() {
            let (dqpn, bsid) = rules::legacy_qp(c, index)?;
            fields["dqpn"] = json!(dqpn);
            if let Some(ip) = bsid {
                a.next_hop = Some(ip.into());
                fields["mpNextHop"] = json!(ip);
            }
        }
    }
    let mut omit_next_hop = matches!(f.safi, safi::MVPN | safi::QP)
        && c["attributeRules"].is_array()
        && a.next_hop.is_none();
    for r in c["nlriRules"].as_array().into_iter().flatten() {
        let ty = string(&r["type"]);
        let val = rules::nlri_value(c, r, index)?;
        if ty == "mpNextHop" || (ty == "bsid" && f.safi == safi::QP) {
            omit_next_hop = false;
            apply_attr(&mut a, "mpNextHop", &val, r, index)?;
            if ty == "bsid" {
                fields["mpNextHop"] = val;
                continue;
            }
        }
        if matches!(ty, "srv6" | "srv6L2" | "srv6L3") {
            special::srv6(&mut a, ty, r, string(&val))?;
        }
        fields[ty] = val;
    }
    let n = if is_prefix_family(f) {
        let (ip, mask, path_id) = rules::prefix(c, index)?;
        ensure!(ip.is_ipv4() == (f.afi == afi::IPV4), "前缀地址族不匹配");
        let mut n = Nlri::ip(ip, mask)?;
        n.family = f;
        if path_id != 0 {
            n.path_id = Some(path_id);
        }
        if f.safi == safi::VPN_UNICAST {
            let text = fields["rd"]
                .as_str()
                .or_else(|| c["rd"].as_str())
                .unwrap_or("0:0");
            n.rd = Some(rd(text)?);
        }
        if matches!(f.safi, safi::LABELED_UNICAST | safi::VPN_UNICAST) {
            let base = num_or(
                &c["label"],
                num_or(&c["labelStart"], FIRST_UNRESERVED_LABEL)?,
            )?;
            let increment = if c["labelMode"] == "increment" {
                num_or(&c["labelStep"], 1)?
            } else {
                0
            };
            let label = base
                .checked_add(increment.checked_mul(index).context("标签越界")?)
                .context("标签越界")?;
            n.labels.push(num_or(&fields["label"], label)?);
        }
        n
    } else {
        special::generate(f, c, index, &mut fields, &mut a, range)?
    };
    let mut ctx = Context::default();
    if n.path_id.is_some() {
        ctx.add_path.push(f);
    }
    let len = encode_nlri(&n, &ctx)?.len() + encode_attributes(&a, &ctx)?.len();
    if let Some(cfg) = speaker.filter(|_| id == family_id::IPV6_UNICAST && len > MAX_ROUTE_BYTES) {
        validate_ipv6_budget(cfg, &n, &a, prepend, ctx)?;
    } else {
        ensure!(len <= MAX_ROUTE_BYTES, "路由超出 BGP 报文长度限制");
    }
    let mp_reach = c["nlriEncoding"] == "mpReach";
    if id == family_id::IPV4_UNICAST {
        fields["nlriEncoding"] = json!(if mp_reach { "mpReach" } else { "auto" });
    }
    Ok(Route {
        nlri: n,
        attributes: a,
        overrides: fields,
        mp_reach,
        export: ExportPolicy {
            prepend,
            omit_next_hop,
        },
    })
}

pub(super) fn export_path(
    a: &mut Attributes,
    prepend: bool,
    peer_type: PeerType,
    confed: u32,
    asn: u32,
) {
    if a.segments.is_empty() && !a.as_path.is_empty() {
        a.segments = a
            .as_path
            .chunks(segment::MAX_ASNS)
            .map(|asns| AsSegment {
                kind: segment::SEQUENCE,
                asns: asns.to_vec(),
            })
            .collect();
    }
    if peer_type == PeerType::Ebgp && confed > 0 {
        a.local_pref = None;
        a.unknown
            .retain(|attr| attr.code != netnexus_bgp_codec::attr::LOCAL_PREF);
        a.segments
            .retain(|s| !matches!(s.kind, segment::CONFED_SEQUENCE | segment::CONFED_SET));
    }
    if prepend && matches!(peer_type, PeerType::Ebgp | PeerType::ConfederationEbgp) {
        let kind = if peer_type == PeerType::ConfederationEbgp {
            segment::CONFED_SEQUENCE
        } else {
            segment::SEQUENCE
        };

        if let Some(first) = a
            .segments
            .first_mut()
            .filter(|s| s.kind == kind && s.asns.len() < segment::MAX_ASNS)
        {
            first.asns.insert(0, asn);
        } else {
            a.segments.insert(
                0,
                AsSegment {
                    kind,
                    asns: vec![asn],
                },
            );
        }
    }
    a.as_path = a
        .segments
        .iter()
        .flat_map(|s| s.asns.iter().copied())
        .collect();
    a.origin.get_or_insert(Origin::Igp);
    if peer_type != PeerType::Ebgp {
        a.local_pref.get_or_insert(DEFAULT_LOCAL_PREF);
    }
}

// Near the size limit, check each export policy using the same path construction
// and codec as real peers. MP_REACH uses a two-byte length in the workspace
// validator, while the codec uses one for this small, single-prefix payload.
fn validate_ipv6_budget(
    cfg: &Config,
    n: &Nlri,
    a: &Attributes,
    prepend: bool,
    mut ctx: Context,
) -> Result<()> {
    use netnexus_bgp_codec::{encode_message, BgpUpdate, Message, MAX_LEN};
    const EXTRA_MP_LENGTH_BYTE: usize = size_of::<u16>() - size_of::<u8>();
    let mut kinds = vec![PeerType::Ibgp, PeerType::Ebgp];
    if !cfg.members.is_empty() {
        kinds.push(PeerType::ConfederationEbgp);
    }
    let require_wide = cfg.confed != 0
        && std::iter::once(&cfg.local_as)
            .chain(&cfg.members)
            .any(|n| u16::try_from(*n).is_err());
    for kind in kinds {
        let advertised = if kind == PeerType::Ebgp && cfg.confed != 0 {
            cfg.confed
        } else {
            cfg.local_as
        };
        let mut attrs = a.clone();
        attrs
            .next_hop
            .get_or_insert(std::net::Ipv6Addr::LOCALHOST.into());
        export_path(&mut attrs, prepend, kind, cfg.confed, advertised);
        let message = Message::Update(BgpUpdate {
            announced: vec![n.clone()],
            attributes: attrs,
            ..Default::default()
        });
        for wide in [true, false] {
            if !wide && require_wide && kind != PeerType::Ebgp {
                continue;
            }
            ctx.four_octet_asns = wide;
            let packet = encode_message(&message, &ctx)
                .with_context(|| format!("IPv6 无法编码到 {MAX_LEN} 字节的 BGP UPDATE 中"))?;
            ensure!(
                packet.len() + EXTRA_MP_LENGTH_BYTE <= MAX_LEN,
                "IPv6 无法编码到 {MAX_LEN} 字节的 BGP UPDATE 中"
            );
        }
    }
    Ok(())
}
