//! Convert the workspace route model to the shared codec's typed NLRI and
//! attributes. Route identity excludes path attributes, e.g. a new MPLS label
//! replaces a path rather than creating a second prefix.
use crate::{
    config::{family, num_or, number, string},
    rules, special,
};
use anyhow::{bail, ensure, Context as _, Result};
use netnexus_bgp_codec::{
    encode_attributes, encode_nlri, AsSegment, Attribute, Attributes, Context, Nlri, Origin,
};
use serde_json::{json, Value};
use std::{fmt::Write, net::Ipv4Addr};

pub type Wire = (Nlri, Attributes, bool, bool);
pub struct Route {
    pub nlri: Nlri,
    pub attributes: Attributes,
    pub body: Value,
    pub mp_reach: bool,
    pub prepend: bool,
}

pub fn hex(bytes: &[u8]) -> String {
    let mut dst = String::with_capacity(bytes.len() * 2);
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
        input.is_ascii() && input.len().is_multiple_of(2),
        "无效的十六进制"
    );
    (0..input.len())
        .step_by(2)
        .map(|i| Ok(u8::from_str_radix(&input[i..i + 2], 16)?))
        .collect()
}

pub fn rd(s: &str) -> Result<[u8; 8]> {
    let (a, b) = s.split_once(':').context("无效的 RD 或扩展团体")?;
    let mut bytes = [0; 8];
    if let Ok(ip) = a.parse::<Ipv4Addr>() {
        bytes[1] = 1;
        bytes[2..6].copy_from_slice(&ip.octets());
        bytes[6..].copy_from_slice(&b.parse::<u16>()?.to_be_bytes());
    } else if let Ok(asn) = a.parse::<u16>() {
        bytes[2..4].copy_from_slice(&asn.to_be_bytes());
        bytes[4..].copy_from_slice(&b.parse::<u32>()?.to_be_bytes());
    } else {
        bytes[1] = 2;
        bytes[2..6].copy_from_slice(&a.parse::<u32>()?.to_be_bytes());
        bytes[6..].copy_from_slice(&b.parse::<u16>()?.to_be_bytes());
    }
    Ok(bytes)
}

fn rd_text(bytes: [u8; 8]) -> String {
    let large = u32::from_be_bytes(bytes[2..6].try_into().unwrap());
    let tail = u16::from_be_bytes([bytes[6], bytes[7]]);
    match bytes[1] {
        0 => format!(
            "{}:{}",
            u16::from_be_bytes([bytes[2], bytes[3]]),
            u32::from_be_bytes(bytes[4..].try_into().unwrap())
        ),
        1 => format!("{}:{tail}", Ipv4Addr::from(large)),
        2 => format!("{large}:{tail}"),
        _ => hex(&bytes),
    }
}

fn extension(s: &str) -> Result<[u8; 8]> {
    if let Some(raw) = s.strip_prefix("hex:") {
        return hex_bytes(raw)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("扩展团体长度必须为 8 字节"));
    }
    let (kind, s) = if let Some(s) = s.strip_prefix("soo:") {
        (3, s)
    } else {
        (2, s.strip_prefix("rt:").unwrap_or(s))
    };
    let mut result = rd(s)?;
    result[0] = result[1];
    result[1] = kind;
    Ok(result)
}

fn extension_text(bytes: &[u8; 8]) -> String {
    if bytes[0] <= 2 && matches!(bytes[1], 2 | 3) {
        let mut rd = *bytes;
        rd[1] = bytes[0];
        rd[0] = 0;
        return format!(
            "{}:{}",
            if bytes[1] == 2 { "rt" } else { "soo" },
            rd_text(rd)
        );
    }
    format!("hex:{}", hex(bytes))
}

// Unreachability identifies a prefix, not a set of Reporter TLVs. Withdrawals
// omit the reporters, and changing them must replace the same route.
pub fn withdrawal(n: &Nlri) -> Nlri {
    let mut wire = n.clone();
    if n.family.safi == 81 && n.raw.len() >= 3 {
        let size = 1 + usize::from(n.raw[2]).div_ceil(8);
        if wire.raw.len() >= 2 + size {
            wire.raw.truncate(2 + size);
            wire.raw[..2].copy_from_slice(&(size as u16).to_be_bytes());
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
    } else if n.family.safi == 81 {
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
        if n.family.safi == 128 {
            n.rd = Some(rd(string(&v["rd"]))?);
        }
        Ok(route_key(&n))
    }

    pub fn describe(n: &Nlri, a: &Attributes) -> Value {
        let origin = a.origin.map(|o| match o {
            Origin::Igp => 0,
            Origin::Egp => 1,
            Origin::Incomplete => 2,
        });
        let ext: Vec<_> = a.extended_communities.iter().map(extension_text).collect();
        let rt = ext
            .iter()
            .filter_map(|v| v.strip_prefix("rt:"))
            .collect::<Vec<_>>()
            .join(" ");
        let communities: Vec<_> = a
            .communities
            .iter()
            .map(|c| format!("{}:{}", c >> 16, c & 65535))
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
            "pathId": n.path_id.unwrap_or(0),
            "rd": n.rd.map(rd_text).unwrap_or_else(|| "0:0".into())
        });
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
        let body = Self::describe(&nlri, &attributes);
        Self {
            nlri,
            attributes,
            body,
            mp_reach: false,
            prepend: true,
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
        u32::from(a.parse::<u16>()?) << 16 | u32::from(b.parse::<u16>()?)
    } else {
        v.parse()?
    })
}

fn append_segment(a: &mut Attributes, kind: u8, value: &Value) -> Result<()> {
    ensure!((1..=4).contains(&kind), "无效的 AS 路径段类型");
    let numbers = words(value)
        .iter()
        .map(|item| asn(item))
        .collect::<Result<Vec<_>>>()?;
    a.as_path.extend_from_slice(&numbers);
    for chunk in numbers.chunks(255) {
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
            a.origin = Some(match number(val)? {
                0 => Origin::Igp,
                1 => Origin::Egp,
                2 => Origin::Incomplete,
                _ => bail!("无效的 ORIGIN"),
            })
        }
        "asPath" => {
            if let Some(segments) = r["segments"].as_array().filter(|v| !v.is_empty()) {
                for seg in segments {
                    let ty = num_or(&seg["segmentType"], num_or(&seg["type"], 2).unwrap_or(2))?
                        .try_into()?;
                    let value = if seg["asNumbers"].is_array() {
                        seg["asNumbers"].clone()
                    } else {
                        rules::value(seg, index)?
                    };
                    append_segment(a, ty, &value)?;
                }
            } else {
                append_segment(a, num_or(&r["segmentType"], 2)?.try_into()?, val)?;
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
                        u32::from(a.parse::<u16>()?) << 16 | u32::from(b.parse::<u16>()?)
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
                flags & 0x80 != 0 && !matches!(code, 1 | 2 | 3 | 14 | 15),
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
            apply_attr(&mut a, ty, &val, r, index)?;
            let mut entry = json!({"type": ty, "value": val, "ruleId": r["id"]});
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
        // Legacy flat configurations always carry MED and LOCAL_PREF defaults.
        a.med = Some(0);
        a.local_pref = Some(100);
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
            if !c[k].is_null() && c[k] != "" {
                apply_attr(&mut a, k, &c[k], c, index)?;
            }
        }
    }
    Ok((a, prepend))
}

pub fn generate(id: u8, c: &Value) -> Result<impl Iterator<Item = Result<Route>> + '_> {
    let list = c["routes"].as_array();
    let count = if let Some(list) = list {
        list.len().try_into()?
    } else {
        num_or(&c["count"], 1)?
    };
    ensure!(
        (1..=1_000_000).contains(&count),
        "每批路由数量必须为 1–1000000"
    );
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
            build(id, &item, 0)
        } else {
            build(id, c, i)
        }
    }))
}

fn build(id: u8, c: &Value, index: u32) -> Result<Route> {
    let f = family(id)?;
    let mut fields = json!({});
    let (mut a, prepend) = attributes(c, index, &mut fields)?;
    for r in c["nlriRules"].as_array().into_iter().flatten() {
        let ty = string(&r["type"]);
        let val = rules::value(r, index)?;
        if ty == "mpNextHop" {
            apply_attr(&mut a, ty, &val, r, index)?;
        }
        if matches!(ty, "srv6" | "srv6L2" | "srv6L3") {
            special::srv6(&mut a, ty, r, string(&val))?;
        }
        fields[ty] = val;
    }
    let n = if matches!(id, 1 | 2 | 4 | 5 | 12 | 13 | 16 | 17) {
        let (ip, mask, path_id) = rules::prefix(c, index)?;
        ensure!(ip.is_ipv4() == (f.afi == 1), "前缀地址族不匹配");
        let mut n = Nlri::ip(ip, mask)?;
        n.family = f;
        if path_id != 0 {
            n.path_id = Some(path_id);
        }
        if matches!(id, 4 | 5) {
            let text = fields["rd"]
                .as_str()
                .or_else(|| c["rd"].as_str())
                .unwrap_or("0:0");
            n.rd = Some(rd(text)?);
        }
        if matches!(f.safi, 4 | 128) {
            let base = num_or(&c["label"], num_or(&c["labelStart"], 16)?)?;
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
        special::generate(f, c, index, &mut fields, &mut a)?
    };
    let mut ctx = Context::default();
    if n.path_id.is_some() {
        ctx.add_path.push(f);
    }
    let len = encode_nlri(&n, &ctx)?.len() + encode_attributes(&a, &ctx)?.len();
    ensure!(len <= 4000, "路由超出 BGP 报文长度限制");
    let mut body = Route::describe(&n, &a);
    body.as_object_mut()
        .unwrap()
        .append(fields.as_object_mut().unwrap());
    let mp_reach = c["nlriEncoding"] == "mpReach";
    if id == 1 {
        body["nlriEncoding"] = json!(if mp_reach { "mpReach" } else { "auto" });
    }
    Ok(Route {
        nlri: n,
        attributes: a,
        body,
        mp_reach,
        prepend,
    })
}
