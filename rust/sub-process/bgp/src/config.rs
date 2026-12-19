//! Adapter for the numeric family IDs and string-valued form fields in the Vue workspace.
use anyhow::{bail, ensure, Context as _, Result};
use netnexus_bgp_codec::{AddressFamily, Capability, Open};
use netnexus_wire::{number as bytes, take};
use serde_json::Value;
use std::net::{IpAddr, Ipv4Addr};

const CONFIG_NAMES: [&str; 22] = [
    "Ipv4UNC",
    "Ipv6UNC",
    "Evpn",
    "Vpnv4",
    "Vpnv6",
    "Ipv4Mvpn",
    "Ipv6Mvpn",
    "Ipv4Qp",
    "Ipv6Qp",
    "Ipv4Flowspec",
    "Ipv6Flowspec",
    "Ipv4Label",
    "Ipv6Label",
    "LinkState",
    "LinkStateVpn",
    "Ipv4Multicast",
    "Ipv6Multicast",
    "Ipv6SrPolicy",
    "Ipv4SrPolicy",
    "Ipv4Mdt",
    "Ipv4Unreachability",
    "Ipv6Unreachability",
];

pub fn family(id: u8) -> Result<AddressFamily> {
    AddressFamily::from_app_id(id).context("不支持的 BGP 地址族")
}

pub fn config_key(name: &str) -> bool {
    matches!(name, "BgpConfig" | "Ipv4PeerConfig" | "Ipv6PeerConfig")
        || name
            .strip_suffix("RouteConfig")
            .is_some_and(|stem| CONFIG_NAMES.contains(&stem))
}

pub fn route_family(stem: &str) -> Result<u8> {
    match stem {
        "Ipv4" => Ok(1),
        "Ipv6" => Ok(2),
        _ => CONFIG_NAMES
            .iter()
            .position(|f| *f == stem)
            .map(|i| (i + 1) as u8)
            .context("不支持的路由类型"),
    }
}

pub fn number(v: &Value) -> Result<u32> {
    if let Some(n) = v.as_u64() {
        return Ok(n.try_into()?);
    }
    v.as_str()
        .unwrap_or_default()
        .trim()
        .parse()
        .context("请输入有效的非负整数")
}

pub fn num_or(v: &Value, default: u32) -> Result<u32> {
    if v.is_null() || v == "" {
        Ok(default)
    } else {
        number(v)
    }
}

pub fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default().trim()
}

fn families(v: &Value) -> Result<Vec<u8>> {
    let mut result = vec![];
    for id in v.as_array().context("请选择 BGP 地址族")? {
        let id = number(id)?.try_into()?;
        family(id)?;
        if !result.contains(&id) {
            result.push(id);
        }
    }
    ensure!(!result.is_empty(), "请选择 BGP 地址族");
    Ok(result)
}

#[derive(Clone)]
pub struct Config {
    pub local_as: u32,
    pub router_id: Ipv4Addr,
    pub port: u16,
    pub families: Vec<u8>,
    pub confed: u32,
    pub members: Vec<u32>,
}

impl Config {
    pub fn parse(v: &Value) -> Result<Self> {
        let local_as = number(&v["localAs"])?;
        let router_id: Ipv4Addr = string(&v["routerId"])
            .parse()
            .context("Router ID 必须为 IPv4 地址")?;
        let port = num_or(&v["port"], 179)?.try_into()?;
        ensure!(
            port != 0 && local_as != 0 && !router_id.is_unspecified() && !router_id.is_multicast(),
            "无效的 BGP 端口、本地 AS 或 Router ID"
        );
        let mut confed = 0;
        let mut members = vec![];
        let c = &v["confederation"];
        if c["enabled"] == true {
            confed = number(&c["identifier"])?;
            ensure!(confed != 0 && confed != local_as, "无效的联盟标识");
            for member in c["peers"].as_array().context("请输入联盟成员")? {
                let n = number(member)?;
                ensure!(n != 0 && n != local_as && n != confed, "无效的联盟成员 AS");
                members.push(n);
            }
        }
        Ok(Self {
            local_as,
            router_id,
            port,
            families: families(&v["addressFamily"])?,
            confed,
            members,
        })
    }
}

#[derive(Clone)]
pub struct PeerConfig {
    pub ip: IpAddr,
    pub peer_as: u32,
    pub local_as: u32,
    pub confed: u32,
    pub peer_type: u8,
    pub open: Open,
    pub port: Option<u16>,
    pub source: Option<IpAddr>,
    pub retry: u64,
}

impl PeerConfig {
    pub fn parse(config: &Config, v: &Value, v6: bool) -> Result<Self> {
        let get = |key: &str, ipv6: &str| {
            if v6 && !v[ipv6].is_null() {
                &v[ipv6]
            } else {
                &v[key]
            }
        };
        let ip: IpAddr = string(get("peerIp", "peerIpv6"))
            .parse()
            .context("请输入有效的邻居 IP")?;
        ensure!(
            ip.is_ipv6() == v6 && !ip.is_multicast() && !ip.is_unspecified(),
            "邻居 IP 地址族错误"
        );
        let peer_as = number(get("peerAs", "peerIpv6As"))?;
        ensure!(peer_as > 0, "无效的邻居 AS");
        let hold_time = num_or(get("holdTime", "holdTimeIpv6"), 180)?.try_into()?;
        ensure!(
            hold_time == 0 || hold_time >= 3,
            "保持时间应为 0 或至少 3 秒"
        );
        let ids = families(get("addressFamily", "addressFamilyIpv6"))?;
        let caps = get("openCap", "openCapIpv6");
        let caps = if caps.is_null() {
            vec![1, 2, 65]
        } else {
            caps.as_array()
                .context("邻居 OPEN 能力必须为列表")?
                .iter()
                .map(number)
                .collect::<Result<Vec<_>>>()?
        };
        let peer_type = match (
            config.confed > 0,
            config.local_as == peer_as,
            config.members.contains(&peer_as),
        ) {
            (false, true, _) => 1,
            (true, true, _) => 3,
            (true, false, true) => 4,
            _ => 2,
        };
        let asn = if peer_type == 2 && config.confed != 0 {
            config.confed
        } else {
            config.local_as
        };
        ensure!(
            caps.contains(&65) || asn <= 65535 && peer_as <= 65535,
            "四字节 AS 需要启用 AS4"
        );
        let mut open = Open {
            asn,
            router_id: config.router_id,
            hold_time,
            families: vec![],
            four_octet_asns: caps.contains(&65),
            route_refresh: caps.contains(&2),
            ..Default::default()
        };
        for id in ids {
            ensure!(config.families.contains(&id), "BGP 地址族 {id} 未启动");
            let f = family(id)?;
            open.families.push(f);
            if caps.contains(&69) && matches!(id, 1 | 2 | 12 | 13) {
                let af = &v["addressFamilyConfig"][id.to_string()];
                let send = af["sendAddPath"] == true;
                let receive = af["receiveAddPath"].as_bool().unwrap_or(send);
                let mode = u8::from(receive) | (u8::from(send) << 1);
                if mode > 0 {
                    open.add_path.push((f, mode));
                }
            }
        }
        if caps.contains(&9) {
            let role = number(get("role", "roleIpv6"))?.try_into()?;
            ensure!(role <= 4, "无效的 BGP 角色");
            open.role = Some(role);
        }
        if caps.contains(&5) {
            open.extended_next_hop = open
                .families
                .iter()
                .filter(|f| f.afi == 1)
                .map(|&f| (f, 2))
                .collect();
        }
        let unreachable = &v["unreachabilityCapability"];
        if open.families.iter().any(|f| f.safi == 81) && unreachable["enabled"] != false {
            let code = num_or(&unreachable["code"], 250)?.try_into()?;
            ensure!(
                !matches!(code, 0 | 1 | 2 | 5 | 9 | 65 | 69),
                "不可达 OPEN 能力编号与已有能力冲突"
            );
            let aggregate = unreachable["aggregation"]
                .as_bool()
                .unwrap_or(caps.contains(&250));
            open.unknown.push(Capability {
                code,
                value: vec![if aggregate { 128 } else { 0 }],
            });
        }
        // The original editor supplies complete type-2 OPEN optional parameters.
        // Parse them into bounded capability TLVs and keep negotiated fields authoritative.
        let custom = string(get("openCapCustom", "openCapCustomIpv6"));
        if !custom.is_empty() {
            let data = crate::route::hex_bytes(&custom.replace("0x", ""))?;
            ensure!(data.len() <= 3800, "OPEN 自定义能力过长");
            let mut input = &data[..];
            while !input.is_empty() {
                let [kind, len] = bytes(&mut input)?;
                ensure!(kind == 2, "只允许 OPEN 能力参数");
                let mut capabilities = take(&mut input, len.into())?;
                while !capabilities.is_empty() {
                    let [code, size] = bytes(&mut capabilities)?;
                    ensure!(
                        !matches!(code, 0 | 1 | 2 | 5 | 9 | 65 | 69 | 128),
                        "不能覆盖已协商的 OPEN 能力"
                    );
                    let value = take(&mut capabilities, size.into())?.to_vec();
                    open.unknown.push(Capability { code, value });
                }
            }
        }
        let remote = v.get("peerPort").or_else(|| v.get("remotePort"));
        let port = if v["passive"] != true
            && (remote.is_some() || v["passive"] == false || v["active"] == true)
        {
            let port = remote.map(number).transpose()?.unwrap_or(179).try_into()?;
            ensure!(port != 0, "无效的邻居端口");
            Some(port)
        } else {
            None
        };
        let source = match string(&v["localIp"]) {
            "" | "N/A" => None,
            s => {
                let src: IpAddr = s.parse()?;
                if src.is_ipv6() != v6 {
                    bail!("源地址与邻居地址族不匹配");
                }
                Some(src)
            }
        };
        let retry = num_or(&v["connectRetry"], 5)?.clamp(1, 3600).into();
        Ok(Self {
            ip,
            peer_as,
            local_as: config.local_as,
            confed: config.confed,
            peer_type,
            open,
            port,
            source,
            retry,
        })
    }
}
