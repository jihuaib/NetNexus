//! Link-state descriptor and attribute builders for the route workspace.
use crate::{
    config::{num_or, number, string},
    route::hex_bytes,
    rules,
};
use anyhow::{ensure, Result};
use netnexus_bgp_codec::{Attribute, Attributes};
use serde_json::{json, Value};
use std::net::IpAddr;

fn tlv(out: &mut Vec<u8>, kind: u16, data: &[u8]) -> Result<()> {
    out.extend(kind.to_be_bytes());
    out.extend(u16::try_from(data.len())?.to_be_bytes());
    out.extend(data);
    Ok(())
}
fn ip(v: &Value) -> Result<Vec<u8>> {
    Ok(super::special::octets(string(v).parse()?))
}
fn node(c: &Value, key: &str, proto: u8) -> Result<Vec<u8>> {
    let mut data = vec![];
    for (field, t) in [("asn", 512), ("bgpLsId", 513)] {
        if !c[field].is_null() && c[field] != "" {
            tlv(&mut data, t, &number(&c[field])?.to_be_bytes())?;
        }
    }
    if !c["areaId"].is_null() && c["areaId"] != "" {
        tlv(&mut data, 514, &ip(&c["areaId"])?)?;
    }
    let router = if proto <= 2 {
        hex_bytes(&string(&c[key]).replace('.', ""))?
    } else {
        ip(&c[key])?
    };
    tlv(
        &mut data,
        if matches!(proto, 7 | 9) { 516 } else { 515 },
        &router,
    )?;
    if proto == 9 {
        let head = ip(&c["headend"])?;
        tlv(&mut data, if head.len() == 4 { 1028 } else { 1029 }, &head)?;
    }
    Ok(data)
}

pub fn encode(
    c: &Value,
    index: u32,
    v: &mut Value,
    a: &mut Attributes,
    rd: Option<[u8; 8]>,
) -> Result<Vec<u8>> {
    let kind = number(&c["routeType"])? as u16;
    ensure!((1..=6).contains(&kind), "不支持的 Link-State 类型");
    let proto: u8 = number(&c["protocolId"])?.try_into()?;
    let mut data = vec![];
    let mut attr = vec![];
    if let Some(bytes) = rd {
        data.extend(bytes);
    }
    data.push(proto);
    let id = c["identifier"].to_string();
    let text = id.trim_matches('"');
    let id = if let Some(s) = text.strip_prefix("0x") {
        u64::from_str_radix(s, 16)?
    } else {
        text.parse()?
    };
    data.extend(id.to_be_bytes());
    v["vpn"] = json!(rd.is_some());
    v["identifier"] = json!(format!("0x{id:016x}"));
    for key in [
        "protocolId",
        "asn",
        "bgpLsId",
        "areaId",
        "routerId",
        "remoteRouterId",
        "nodeName",
        "endpoint",
        "color",
        "headend",
        "originatorAddress",
        "discriminator",
        "localLinkId",
        "remoteLinkId",
        "linkMode",
        "interfaceAddress",
        "neighborAddress",
        "lsSid",
        "ospfRouteType",
    ] {
        if let Some(val) = c.get(key) {
            v[key] = val.clone();
        }
    }
    if kind == 1 && proto > 2 && index != 0 {
        let addr: IpAddr = string(&c["routerId"]).parse()?;
        v["routerId"] = json!(rules::increment(addr, 32, 1, index)?);
    }
    tlv(&mut data, 256, &node(v, "routerId", proto)?)?;
    match kind {
        1 => {
            if !string(&c["nodeName"]).is_empty() {
                tlv(&mut attr, 1026, string(&c["nodeName"]).as_bytes())?;
            }
        }
        2 => {
            tlv(&mut data, 257, &node(c, "remoteRouterId", proto)?)?;
            if c["linkMode"] == "id" {
                let local = number(&c["localLinkId"])?
                    .checked_add(index)
                    .ok_or_else(|| anyhow::anyhow!("Link ID 越界"))?;
                let mut ids = local.to_be_bytes().to_vec();
                ids.extend(number(&c["remoteLinkId"])?.to_be_bytes());
                tlv(&mut data, 258, &ids)?;
                v["localLinkId"] = json!(local);
            } else {
                let t = if c["linkMode"] == "ipv4" { 259 } else { 261 };
                tlv(&mut data, t, &ip(&c["interfaceAddress"])?)?;
                tlv(&mut data, t + 1, &ip(&c["neighborAddress"])?)?;
            }
            if !c["igpMetric"].is_null() && c["igpMetric"] != "" {
                let metric = number(&c["igpMetric"])?.to_be_bytes();
                tlv(
                    &mut attr,
                    1095,
                    &metric[if matches!(proto, 3 | 6) { 2 } else { 1 }..],
                )?;
            }
        }
        3 | 4 => {
            if !c["ospfRouteType"].is_null() {
                tlv(&mut data, 264, &[number(&c["ospfRouteType"])?.try_into()?])?;
            }
            let (addr, mask, _) = rules::prefix(c, index)?;
            ensure!(addr.is_ipv4() == (kind == 3), "BGP-LS 地址族错误");
            let mut prefix = vec![mask];
            prefix.extend(&super::special::octets(addr)[..usize::from(mask).div_ceil(8)]);
            tlv(&mut data, 265, &prefix)?;
            v["ip"] = json!(addr);
            v["mask"] = json!(mask);
            if !c["prefixMetric"].is_null() && c["prefixMetric"] != "" {
                tlv(&mut attr, 1155, &number(&c["prefixMetric"])?.to_be_bytes())?;
            }
        }
        5 => {
            let ep = ip(&c["endpoint"])?;
            let org = ip(&c["originatorAddress"])?;
            let mut value = vec![
                number(&c["protocolOrigin"])?.try_into()?,
                (u8::from(ep.len() == 16) << 7) | (u8::from(org.len() == 16) << 6),
                0,
                0,
            ];
            value.extend(ep);
            for key in ["color", "originatorAs"] {
                value.extend(number(&c[key])?.to_be_bytes());
            }
            value.extend(org);
            value.extend(number(&c["discriminator"])?.to_be_bytes());
            tlv(&mut data, 554, &value)?;
        }
        6 => {
            if !c["mtId"].is_null() && c["mtId"] != "" {
                tlv(
                    &mut data,
                    263,
                    &u16::try_from(number(&c["mtId"])?)?.to_be_bytes(),
                )?;
            }
            tlv(&mut data, 518, &ip(&c["lsSid"])?)?;
            let mut endpoint = u16::try_from(num_or(&c["endpointBehavior"], 1)?)?
                .to_be_bytes()
                .to_vec();
            endpoint.push(num_or(&c["sidFlags"], 0)?.try_into()?);
            endpoint.push(num_or(&c["algorithm"], 0)?.try_into()?);
            tlv(&mut attr, 1250, &endpoint)?;
        }
        _ => unreachable!(),
    }
    if !attr.is_empty() {
        a.unknown.push(Attribute {
            flags: 0x80,
            code: 29,
            value: attr,
        });
    }
    let mut raw = vec![];
    tlv(&mut raw, kind, &data)?;
    Ok(raw)
}
