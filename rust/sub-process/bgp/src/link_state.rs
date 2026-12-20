//! Link-state descriptor and attribute builders for the route workspace.
use crate::{
    config::{num_or, number, string},
    route::{hex_bytes, HEX_RADIX},
    rules,
};
use anyhow::{ensure, Result};
use netnexus_bgp_codec::{
    attr, attr_flags, link_nlri as nlri, link_protocol as protocol, link_tlv as code, Attribute,
    Attributes, IPV4_BITS, IPV4_LEN, IPV6_LEN, RD_LEN,
};
use serde_json::{json, Value};
use std::net::IpAddr;

const OSPF_METRIC_BYTES: usize = 2;
const ISIS_METRIC_BYTES: usize = 3;
const ENDPOINT_IPV6: u8 = 0x80;
const ORIGINATOR_IPV6: u8 = 0x40;
const DEFAULT_ENDPOINT_BEHAVIOR: u32 = 1;
const DEFAULT_SID_FLAGS: u32 = 0;
const SPF_ALGORITHM: u32 = 0;

fn tlv(out: &mut Vec<u8>, kind: usize, data: &[u8]) -> Result<()> {
    out.extend(u16::try_from(kind)?.to_be_bytes());
    out.extend(u16::try_from(data.len())?.to_be_bytes());
    out.extend(data);
    Ok(())
}
fn ip(v: &Value) -> Result<Vec<u8>> {
    Ok(super::special::octets(string(v).parse()?))
}
fn node(c: &Value, key: &str, proto: u8) -> Result<Vec<u8>> {
    let mut data = vec![];
    for (field, t) in [
        ("asn", code::AUTONOMOUS_SYSTEM),
        ("bgpLsId", code::BGP_LS_ID),
    ] {
        if !c[field].is_null() && c[field] != "" {
            tlv(&mut data, t, &number(&c[field])?.to_be_bytes())?;
        }
    }
    if !c["areaId"].is_null() && c["areaId"] != "" {
        tlv(&mut data, code::OSPF_AREA_ID, &ip(&c["areaId"])?)?;
    }
    let router = if proto <= protocol::ISIS_L2 {
        hex_bytes(&string(&c[key]).replace('.', ""))?
    } else {
        ip(&c[key])?
    };
    tlv(
        &mut data,
        if matches!(proto, protocol::BGP | protocol::SEGMENT_ROUTING) {
            code::BGP_ROUTER_ID
        } else {
            code::IGP_ROUTER_ID
        },
        &router,
    )?;
    if proto == protocol::SEGMENT_ROUTING {
        let head = ip(&c["headend"])?;
        tlv(
            &mut data,
            if head.len() == IPV4_LEN {
                code::IPV4_ROUTER_ID
            } else {
                code::IPV6_ROUTER_ID
            },
            &head,
        )?;
    }
    Ok(data)
}

pub fn encode(
    c: &Value,
    index: u32,
    v: &mut Value,
    a: &mut Attributes,
    rd: Option<[u8; RD_LEN]>,
) -> Result<Vec<u8>> {
    let kind = usize::from(number(&c["routeType"])? as u16);
    ensure!(
        (nlri::NODE..=nlri::SRV6_SID).contains(&kind),
        "不支持的 Link-State 类型"
    );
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
        u64::from_str_radix(s, HEX_RADIX)?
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
    if kind == nlri::NODE && proto > protocol::ISIS_L2 && index != 0 {
        let addr: IpAddr = string(&c["routerId"]).parse()?;
        v["routerId"] = json!(rules::increment(addr, IPV4_BITS, 1, index)?);
    }
    tlv(&mut data, code::LOCAL_NODE, &node(v, "routerId", proto)?)?;
    match kind {
        nlri::NODE => {
            if !string(&c["nodeName"]).is_empty() {
                tlv(
                    &mut attr,
                    code::NODE_NAME,
                    string(&c["nodeName"]).as_bytes(),
                )?;
            }
        }
        nlri::LINK => {
            tlv(
                &mut data,
                code::REMOTE_NODE,
                &node(c, "remoteRouterId", proto)?,
            )?;
            if c["linkMode"] == "id" {
                let local = number(&c["localLinkId"])?
                    .checked_add(index)
                    .ok_or_else(|| anyhow::anyhow!("Link ID 越界"))?;
                let mut ids = local.to_be_bytes().to_vec();
                ids.extend(number(&c["remoteLinkId"])?.to_be_bytes());
                tlv(&mut data, code::LINK_IDS, &ids)?;
                v["localLinkId"] = json!(local);
            } else {
                let (interface, neighbor) = if c["linkMode"] == "ipv4" {
                    (code::IPV4_INTERFACE, code::IPV4_NEIGHBOR)
                } else {
                    (code::IPV6_INTERFACE, code::IPV6_NEIGHBOR)
                };
                tlv(&mut data, interface, &ip(&c["interfaceAddress"])?)?;
                tlv(&mut data, neighbor, &ip(&c["neighborAddress"])?)?;
            }
            if !c["igpMetric"].is_null() && c["igpMetric"] != "" {
                let metric = number(&c["igpMetric"])?.to_be_bytes();
                let bytes = if matches!(proto, protocol::OSPF_V2 | protocol::OSPF_V3) {
                    OSPF_METRIC_BYTES
                } else {
                    ISIS_METRIC_BYTES
                };
                tlv(&mut attr, code::IGP_METRIC, &metric[metric.len() - bytes..])?;
            }
        }
        nlri::IPV4_PREFIX | nlri::IPV6_PREFIX => {
            if !c["ospfRouteType"].is_null() {
                tlv(
                    &mut data,
                    code::OSPF_ROUTE_TYPE,
                    &[number(&c["ospfRouteType"])?.try_into()?],
                )?;
            }
            let (addr, mask, _) = rules::prefix(c, index)?;
            ensure!(
                addr.is_ipv4() == (kind == nlri::IPV4_PREFIX),
                "BGP-LS 地址族错误"
            );
            let mut prefix = vec![mask];
            prefix.extend(
                &super::special::octets(addr)[..usize::from(mask).div_ceil(u8::BITS as usize)],
            );
            tlv(&mut data, code::IP_REACHABILITY, &prefix)?;
            v["ip"] = json!(addr);
            v["mask"] = json!(mask);
            if !c["prefixMetric"].is_null() && c["prefixMetric"] != "" {
                tlv(
                    &mut attr,
                    code::PREFIX_METRIC,
                    &number(&c["prefixMetric"])?.to_be_bytes(),
                )?;
            }
        }
        nlri::SR_POLICY => {
            let ep = ip(&c["endpoint"])?;
            let org = ip(&c["originatorAddress"])?;
            let mut value = vec![
                number(&c["protocolOrigin"])?.try_into()?,
                (if ep.len() == IPV6_LEN {
                    ENDPOINT_IPV6
                } else {
                    0
                }) | (if org.len() == IPV6_LEN {
                    ORIGINATOR_IPV6
                } else {
                    0
                }),
                0,
                0,
            ];
            value.extend(ep);
            for key in ["color", "originatorAs"] {
                value.extend(number(&c[key])?.to_be_bytes());
            }
            value.extend(org);
            value.extend(number(&c["discriminator"])?.to_be_bytes());
            tlv(&mut data, code::SR_POLICY, &value)?;
        }
        nlri::SRV6_SID => {
            if !c["mtId"].is_null() && c["mtId"] != "" {
                tlv(
                    &mut data,
                    code::MULTI_TOPOLOGY,
                    &u16::try_from(number(&c["mtId"])?)?.to_be_bytes(),
                )?;
            }
            tlv(&mut data, code::SRV6_SID_INFO, &ip(&c["lsSid"])?)?;
            let mut endpoint =
                u16::try_from(num_or(&c["endpointBehavior"], DEFAULT_ENDPOINT_BEHAVIOR)?)?
                    .to_be_bytes()
                    .to_vec();
            endpoint.push(num_or(&c["sidFlags"], DEFAULT_SID_FLAGS)?.try_into()?);
            endpoint.push(num_or(&c["algorithm"], SPF_ALGORITHM)?.try_into()?);
            tlv(&mut attr, code::ENDPOINT_BEHAVIOR, &endpoint)?;
        }
        _ => unreachable!(),
    }
    if !attr.is_empty() {
        a.unknown.push(Attribute {
            flags: attr_flags::OPTIONAL,
            code: attr::LINK_STATE,
            value: attr,
        });
    }
    let mut raw = vec![];
    tlv(&mut raw, kind, &data)?;
    Ok(raw)
}
