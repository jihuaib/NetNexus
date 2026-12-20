//! Adapter for the numeric family IDs and string-valued form fields in the Vue workspace.
use anyhow::{bail, ensure, Context as _, Result};
use netnexus_bgp_codec::{
    add_path, afi, capability as cap, role, safi, AddressFamily, Capability, Open,
    CAPABILITIES_PARAMETER, DEFAULT_PORT, HOLD_TIME_DISABLED,
};
use netnexus_wire::{number as bytes, take};
use serde_json::Value;
use std::net::{IpAddr, Ipv4Addr};

pub(crate) const MIN_HOLD_SECS: u16 = 3;
const DEFAULT_HOLD_SECS: u32 = 180;
const DEFAULT_CONNECT_RETRY_SECS: u32 = 5;
const MAX_CONNECT_RETRY_SECS: u32 = 60 * 60;
const MAX_CUSTOM_OPEN_BYTES: usize = 3_800;
const MAX_LEGACY_ASN: u32 = u16::MAX as u32;
pub(crate) const DEFAULT_VRF_INDEX: u32 = 0;
pub(crate) const DEFAULT_LOCAL_PREF: u32 = 100;
pub(crate) const MAX_BATCH_ROUTES: u32 = 1_000_000;

// Numeric peer types are part of the Vue contract (electron/const/bgpConst.js).
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PeerType {
    Ibgp = 1,
    Ebgp = 2,
    ConfederationIbgp = 3,
    ConfederationEbgp = 4,
}

// IDs persisted in the application model, distinct from wire AFI/SAFI.
pub(crate) mod family_id {
    pub const IPV4_UNICAST: u8 = 1;
    pub const IPV6_UNICAST: u8 = 2;
    pub const IPV4_LABEL: u8 = 12;
}

pub(crate) fn is_prefix_family(f: AddressFamily) -> bool {
    matches!(
        f.safi,
        safi::UNICAST | safi::MULTICAST | safi::LABELED_UNICAST | safi::VPN_UNICAST
    )
}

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
        "Ipv4" => Ok(family_id::IPV4_UNICAST),
        "Ipv6" => Ok(family_id::IPV6_UNICAST),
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

fn confederation_asn(value: &Value) -> Result<u32> {
    if let Some(text) = value.as_str() {
        ensure!(
            text.trim().bytes().all(|b| b.is_ascii_digit()),
            "联盟 AS 必须为十进制整数"
        );
    }
    let n = number(value)?;
    ensure!((1..u32::MAX).contains(&n), "无效的联盟 AS");
    Ok(n)
}

impl Config {
    pub fn parse(v: &Value) -> Result<Self> {
        let local_as = number(&v["localAs"])?;
        let router_id: Ipv4Addr = string(&v["routerId"])
            .parse()
            .context("Router ID 必须为 IPv4 地址")?;
        let port = num_or(&v["port"], DEFAULT_PORT.into())?.try_into()?;
        ensure!(
            port != 0 && local_as != 0 && !router_id.is_unspecified() && !router_id.is_multicast(),
            "无效的 BGP 端口、本地 AS 或 Router ID"
        );
        let mut confed = 0;
        let mut members = vec![];
        let c = &v["confederation"];
        if c["enabled"] == true {
            confederation_asn(&v["localAs"])?;
            confed = confederation_asn(&c["identifier"])?;
            ensure!(confed != local_as, "联盟 ID 不能与 Local AS 相同");
            if let Some(peers) = c.get("peers") {
                let mut seen = std::collections::HashSet::new();
                for member in peers.as_array().context("联盟成员 AS 必须为列表")? {
                    let n = confederation_asn(member)?;
                    ensure!(n != local_as, "联盟成员 AS 列表无需填写 Local AS");
                    ensure!(n != confed, "联盟成员 AS 不能与联盟 ID 相同");
                    ensure!(seen.insert(n), "联盟成员 AS {n} 重复");
                    members.push(n);
                }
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
    pub peer_type: PeerType,
    pub requires_confed_as4: bool,
    pub open: Open,
    pub port: Option<u16>,
    pub source: Option<IpAddr>,
    pub retry: u64,
}

fn reserved_capability(code: u8) -> bool {
    matches!(
        code,
        0 | cap::MULTIPROTOCOL
            | cap::ROUTE_REFRESH
            | cap::EXTENDED_NEXT_HOP
            | cap::ROLE
            | cap::FOUR_OCTET_ASN
            | cap::ADD_PATH
    )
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
        let input_as = get("peerAs", "peerIpv6As");
        let peer_as = if config.confed != 0 {
            let n = confederation_asn(input_as)?;
            ensure!(n != config.confed, "Peer AS 不能与本地联盟 ID 相同");
            n
        } else {
            number(input_as)?
        };
        ensure!(peer_as > 0, "无效的邻居 AS");
        let hold_time = num_or(get("holdTime", "holdTimeIpv6"), DEFAULT_HOLD_SECS)?.try_into()?;
        ensure!(
            hold_time == HOLD_TIME_DISABLED || hold_time >= MIN_HOLD_SECS,
            "保持时间应为 0 或至少 3 秒"
        );
        let ids = families(get("addressFamily", "addressFamilyIpv6"))?;
        let caps = get("openCap", "openCapIpv6");
        let caps = if caps.is_null() {
            vec![
                cap::MULTIPROTOCOL.into(),
                cap::ROUTE_REFRESH.into(),
                cap::FOUR_OCTET_ASN.into(),
            ]
        } else {
            caps.as_array()
                .context("邻居 OPEN 能力必须为列表")?
                .iter()
                .map(number)
                .collect::<Result<Vec<_>>>()?
        };
        let enabled = |code: u8| caps.contains(&u32::from(code));
        let peer_type = match (
            config.confed > 0,
            config.local_as == peer_as,
            config.members.contains(&peer_as),
        ) {
            (false, true, _) => PeerType::Ibgp,
            (true, true, _) => PeerType::ConfederationIbgp,
            (true, false, true) => PeerType::ConfederationEbgp,
            _ => PeerType::Ebgp,
        };
        let asn = if peer_type == PeerType::Ebgp && config.confed != 0 {
            config.confed
        } else {
            config.local_as
        };
        // RFC 6793 section 7 requires AS4 support throughout a confederation
        // containing any four-octet member, including on two-octet internal links.
        let requires_confed_as4 = matches!(
            peer_type,
            PeerType::ConfederationIbgp | PeerType::ConfederationEbgp
        ) && (config.local_as > MAX_LEGACY_ASN
            || config.members.iter().any(|&n| n > MAX_LEGACY_ASN));
        ensure!(
            enabled(cap::FOUR_OCTET_ASN)
                || (!requires_confed_as4 && asn <= MAX_LEGACY_ASN && peer_as <= MAX_LEGACY_ASN),
            "四字节 AS 需要启用 AS4"
        );
        let mut open = Open {
            asn,
            router_id: config.router_id,
            hold_time,
            families: vec![],
            four_octet_asns: enabled(cap::FOUR_OCTET_ASN),
            route_refresh: enabled(cap::ROUTE_REFRESH),
            ..Default::default()
        };
        for id in ids {
            ensure!(config.families.contains(&id), "BGP 地址族 {id} 未启动");
            let f = family(id)?;
            open.families.push(f);
            if enabled(cap::ADD_PATH) && matches!(f.safi, safi::UNICAST | safi::LABELED_UNICAST) {
                let af = &v["addressFamilyConfig"][id.to_string()];
                let send = af["sendAddPath"] == true;
                let receive = af["receiveAddPath"].as_bool().unwrap_or(send);
                let mode = match (receive, send) {
                    (true, true) => add_path::BOTH,
                    (true, false) => add_path::RECEIVE,
                    (false, true) => add_path::SEND,
                    (false, false) => 0,
                };
                if mode > 0 {
                    open.add_path.push((f, mode));
                }
            }
        }
        if enabled(cap::ROLE) {
            let role = number(get("role", "roleIpv6"))?.try_into()?;
            ensure!(role <= role::PEER, "无效的 BGP 角色");
            open.role = Some(role);
        }
        if enabled(cap::EXTENDED_NEXT_HOP) {
            open.extended_next_hop = open
                .families
                .iter()
                .filter(|f| f.afi == afi::IPV4)
                .map(|&f| (f, afi::IPV6))
                .collect();
        }
        let unreachable = &v["unreachabilityCapability"];
        if open.families.iter().any(|f| f.safi == safi::UNREACHABILITY)
            && unreachable["enabled"] != false
        {
            let code =
                num_or(&unreachable["code"], cap::ENHANCED_UNREACHABILITY.into())?.try_into()?;
            ensure!(
                !reserved_capability(code),
                "不可达 OPEN 能力编号与已有能力冲突"
            );
            let aggregate = unreachable["aggregation"]
                .as_bool()
                .unwrap_or(enabled(cap::ENHANCED_UNREACHABILITY));
            open.unknown.push(Capability {
                code,
                value: vec![if aggregate { cap::AGGREGATION } else { 0 }],
            });
        }
        // The original editor supplies complete type-2 OPEN optional parameters.
        // Parse them into bounded capability TLVs and keep negotiated fields authoritative.
        let custom = string(get("openCapCustom", "openCapCustomIpv6"));
        if !custom.is_empty() {
            let data = crate::route::hex_bytes(&custom.replace("0x", ""))?;
            ensure!(data.len() <= MAX_CUSTOM_OPEN_BYTES, "OPEN 自定义能力过长");
            let mut input = &data[..];
            while !input.is_empty() {
                let [kind, len] = bytes(&mut input)?;
                ensure!(kind == CAPABILITIES_PARAMETER, "只允许 OPEN 能力参数");
                let mut capabilities = take(&mut input, len.into())?;
                while !capabilities.is_empty() {
                    let [code, size] = bytes(&mut capabilities)?;
                    ensure!(
                        !reserved_capability(code) && code != cap::LEGACY_ROUTE_REFRESH,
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
            let port = remote
                .map(number)
                .transpose()?
                .unwrap_or(DEFAULT_PORT.into())
                .try_into()?;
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
        let retry = num_or(&v["connectRetry"], DEFAULT_CONNECT_RETRY_SECS)?
            .clamp(1, MAX_CONNECT_RETRY_SECS)
            .into();
        Ok(Self {
            ip,
            peer_as,
            local_as: config.local_as,
            confed: config.confed,
            peer_type,
            requires_confed_as4,
            open,
            port,
            source,
            retry,
        })
    }
}
