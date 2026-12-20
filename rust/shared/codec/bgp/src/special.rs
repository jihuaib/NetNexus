//! Structured fields of multiprotocol routes. The wire key remains lossless
//! even if descriptors or components are unknown to this version.
use crate::{
    afi, evpn, flow_spec as flow, link_nlri, link_protocol, link_tlv as ls, safi, Nlri, IPV4_BITS,
    IPV4_LEN, IPV6_BITS, IPV6_LEN, OCTET_BITS, RD_LEN, SR_POLICY_IPV4_LEN, SR_POLICY_IPV6_LEN,
};
use anyhow::{bail, ensure, Result};
use netnexus_wire::{network::ethernet::MAC_LEN, number, take, word};
use serde::Serialize;
use std::{
    fmt::Write,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SrPolicy {
    pub distinguisher: u32,
    pub color: u32,
    pub endpoint: IpAddr,
}

pub(super) fn hex(bytes: &[u8], separator: &str) -> String {
    let mut out = String::new();
    for (i, v) in bytes.iter().enumerate() {
        if i > 0 {
            out.push_str(separator);
        }
        let _ = write!(out, "{v:02x}");
    }
    out
}

pub(super) fn ip(input: &mut &[u8], v6: bool) -> Result<IpAddr> {
    Ok(if v6 {
        Ipv6Addr::from(number::<IPV6_LEN>(input)?).into()
    } else {
        Ipv4Addr::from(number::<IPV4_LEN>(input)?).into()
    })
}

/// EVPN forwarding data alongside the canonical route text. Label words are
/// left intact because the encapsulation determines whether they carry VNIs.
pub struct Evpn<'a> {
    pub prefix: String,
    pub rd: [u8; RD_LEN],
    pub esi: String,
    pub tag: u32,
    pub gateway: Option<(IpAddr, u8)>,
    pub labels: &'a [u8],
}

fn evpn(mut data: &[u8]) -> Result<Evpn<'_>> {
    let [kind, len] = number(&mut data)?;
    ensure!(data.len() == usize::from(len), "invalid EVPN route length");
    let rd = number(&mut data)?;
    let esi = if matches!(
        kind,
        evpn::AUTO_DISCOVERY | evpn::MAC_IP | evpn::ETHERNET_SEGMENT | evpn::IP_PREFIX
    ) {
        hex(take(&mut data, evpn::ESI_LEN)?, ":")
    } else {
        String::new()
    };
    let tag = if kind != evpn::ETHERNET_SEGMENT {
        u32::from_be_bytes(number(&mut data)?)
    } else {
        0
    };
    let mut gateway = None;
    let prefix = match kind {
        evpn::AUTO_DISCOVERY => format!("evpn:ad:esi={esi}:tag={tag}"),
        evpn::MAC_IP => {
            ensure!(
                number::<1>(&mut data)? == [MAC_LEN as u8 * u8::BITS as u8],
                "invalid MAC length"
            );
            let mac = hex(take(&mut data, MAC_LEN)?, ":");
            let [bits] = number(&mut data)?;
            ensure!(
                matches!(bits, evpn::NO_IP_BITS | IPV4_BITS | IPV6_BITS),
                "invalid IP length"
            );
            let mut out = format!("evpn:mac-ip:tag={tag}:mac={mac}");
            if bits != evpn::NO_IP_BITS {
                write!(out, ":ip={}", ip(&mut data, bits == IPV6_BITS)?)?;
            }
            out
        }
        evpn::INCLUSIVE_MULTICAST | evpn::ETHERNET_SEGMENT => {
            let [bits] = number(&mut data)?;
            ensure!(matches!(bits, IPV4_BITS | IPV6_BITS), "invalid IP length");
            let origin = ip(&mut data, bits == IPV6_BITS)?;
            if kind == evpn::INCLUSIVE_MULTICAST {
                format!("evpn:imet:tag={tag}:origin={origin}")
            } else {
                format!("evpn:es:esi={esi}:origin={origin}")
            }
        }
        evpn::IP_PREFIX => {
            ensure!(
                matches!(len, evpn::IPV4_PREFIX_LEN | evpn::IPV6_PREFIX_LEN),
                "invalid EVPN IP prefix length"
            );
            let [bits] = number(&mut data)?;
            let v6 = len == evpn::IPV6_PREFIX_LEN;
            let network = Nlri::ip(ip(&mut data, v6)?, bits)?;
            gateway = Some((ip(&mut data, v6)?, bits));
            network.to_string()
        }
        _ => bail!("unsupported EVPN route"),
    };
    let labels = if matches!(kind, evpn::AUTO_DISCOVERY | evpn::MAC_IP | evpn::IP_PREFIX) {
        data
    } else {
        &[]
    };
    Ok(Evpn {
        prefix,
        rd,
        esi,
        tag,
        gateway,
        labels,
    })
}

fn prefix(data: &mut &[u8], v6: bool, offset_field: bool) -> Result<String> {
    let [bits] = number(data)?;
    let offset = if v6 && offset_field {
        number::<1>(data)?[0]
    } else {
        0
    };
    ensure!(
        offset <= bits && bits <= if v6 { IPV6_BITS } else { IPV4_BITS },
        "invalid prefix offset or length"
    );
    let pattern = take(data, usize::from(bits - offset).div_ceil(OCTET_BITS))?;
    let mut bytes = [0u8; IPV6_LEN];
    let shift = |bit: usize| OCTET_BITS - 1 - bit % OCTET_BITS;
    for i in 0..usize::from(bits - offset) {
        let j = i + usize::from(offset);
        bytes[j / OCTET_BITS] |= ((pattern[i / OCTET_BITS] >> shift(i)) & 1) << shift(j);
    }
    let mut text = format!("{}/{bits}", ip(&mut bytes.as_slice(), v6)?);
    if offset != 0 {
        write!(text, " offset {offset}")?;
    }
    Ok(text)
}

fn flow(mut data: &[u8], v6: bool, vpn: bool) -> Result<String> {
    let [len] = number(&mut data)?;
    if len >= flow::EXTENDED_LENGTH {
        take(&mut data, 1)?;
    }
    if vpn {
        take(&mut data, RD_LEN)?;
    }
    let names = [
        "",
        "dst",
        "src",
        "proto",
        "port",
        "dst-port",
        "src-port",
        "icmp-type",
        "icmp-code",
        "tcp-flags",
        "packet-length",
        "dscp",
        "fragment",
        "flow-label",
    ];
    let cmp = ["false", "=", ">", ">=", "<", "<=", "!=", "true"];
    let mask = ["any", "match", "not any", "not match"];
    let mut components = Vec::new();
    while !data.is_empty() {
        let [kind] = number(&mut data)?;
        ensure!(
            (flow::DST_PREFIX..=flow::FLOW_LABEL).contains(&kind),
            "invalid FlowSpec component"
        );
        let mut text = names[usize::from(kind)].to_owned();
        if kind <= flow::SRC_PREFIX {
            write!(text, "={}", prefix(&mut data, v6, true)?)?;
        } else {
            loop {
                let [op] = number(&mut data)?;
                let size = 1usize << ((op >> flow::LENGTH_SHIFT) & flow::LENGTH_MASK);
                let value = take(&mut data, size)?
                    .iter()
                    .fold(0u64, |n, &b| (n << u8::BITS) | u64::from(b));
                if op & flow::AND != 0 {
                    text.push_str(" and");
                }
                let symbol = if matches!(kind, flow::TCP_FLAGS | flow::FRAGMENT) {
                    mask[usize::from(op & flow::BITMASK_OPERATOR)]
                } else {
                    cmp[usize::from(op & flow::NUMERIC_OPERATOR)]
                };
                write!(text, " {symbol} {value}")?;
                if op & flow::END != 0 {
                    break;
                }
            }
        }
        components.push(text);
    }
    ensure!(!components.is_empty(), "empty FlowSpec NLRI");
    Ok(components.join("; "))
}

/// The 16-bit type/length envelope is shared by BGP-LS descriptors,
/// attributes and their sub-TLVs.
pub fn ls_tlv<'a>(bytes: &mut &'a [u8]) -> Result<(usize, &'a [u8])> {
    let kind = word(bytes)?;
    let len = word(bytes)?;
    Ok((kind, take(bytes, len)?))
}

pub fn descriptor_name(kind: usize) -> Option<&'static str> {
    Some(match kind {
        ls::LOCAL_NODE => "Local Node Descriptors",
        ls::REMOTE_NODE => "Remote Node Descriptors",
        ls::LINK_IDS => "Link Local/Remote IDs",
        ls::IPV4_INTERFACE => "IPv4 Interface Address",
        ls::IPV4_NEIGHBOR => "IPv4 Neighbor Address",
        ls::IPV6_INTERFACE => "IPv6 Interface Address",
        ls::IPV6_NEIGHBOR => "IPv6 Neighbor Address",
        ls::MULTI_TOPOLOGY => "Multi-Topology ID",
        ls::OSPF_ROUTE_TYPE => "OSPF Route Type",
        ls::IP_REACHABILITY => "IP Reachability",
        ls::AUTONOMOUS_SYSTEM => "Autonomous System",
        ls::BGP_LS_ID => "BGP-LS Identifier",
        ls::OSPF_AREA_ID => "OSPF Area ID",
        ls::IGP_ROUTER_ID => "IGP Router ID",
        ls::BGP_ROUTER_ID => "BGP Router-ID",
        ls::MEMBER_AS => "Member-AS Number",
        ls::SRV6_SID_INFO => "SRv6 SID Information",
        ls::IPV4_ROUTER_ID => "IPv4 Router-ID",
        ls::IPV6_ROUTER_ID => "IPv6 Router-ID",
        _ => return None,
    })
}

fn descriptors(mut data: &[u8], v6: bool, child: bool, include_raw: bool) -> Result<Vec<String>> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let (kind, mut body) = ls_tlv(&mut data)?;
        let len = body.len();
        let opaque = |bytes: &[u8]| {
            if include_raw {
                hex(bytes, "")
            } else {
                format!("len={}", bytes.len())
            }
        };
        let Some(name) = descriptor_name(kind) else {
            out.push(format!("Unknown ({kind})={}", opaque(body)));
            continue;
        };
        let value = match kind {
            ls::LOCAL_NODE | ls::REMOTE_NODE if !child => {
                descriptors(body, v6, true, include_raw)?.join(", ")
            }
            ls::LINK_IDS => format!(
                "{}->{}",
                u32::from_be_bytes(number(&mut body)?),
                u32::from_be_bytes(number(&mut body)?)
            ),
            ls::IPV4_INTERFACE
            | ls::IPV4_NEIGHBOR
            | ls::OSPF_AREA_ID..=ls::BGP_ROUTER_ID
            | ls::IPV4_ROUTER_ID
                if len == IPV4_LEN =>
            {
                ip(&mut body, false)?.to_string()
            }
            ls::IPV6_INTERFACE | ls::IPV6_NEIGHBOR | ls::SRV6_SID_INFO | ls::IPV6_ROUTER_ID
                if len == IPV6_LEN =>
            {
                ip(&mut body, true)?.to_string()
            }
            ls::MULTI_TOPOLOGY => (word(&mut body)? & ls::MULTI_TOPOLOGY_MASK).to_string(),
            ls::OSPF_ROUTE_TYPE => number::<1>(&mut body)?[0].to_string(),
            ls::IP_REACHABILITY => prefix(&mut body, v6, false)?,
            ls::AUTONOMOUS_SYSTEM | ls::BGP_LS_ID | ls::MEMBER_AS => {
                u32::from_be_bytes(number(&mut body)?).to_string()
            }
            _ => opaque(body),
        };
        out.push(format!("{name}={value}"));
    }
    Ok(out)
}

pub struct LinkState<'a> {
    pub kind: usize,
    pub rd: Option<[u8; RD_LEN]>,
    pub protocol: u8,
    pub identifier: u64,
    pub descriptors: &'a [u8],
}

impl<'a> LinkState<'a> {
    /// RFC 9857 candidate-path descriptor. Endpoint and originator addresses
    /// have independent address-family flags.
    pub fn policy_descriptor(mut value: &[u8]) -> Result<String> {
        let [origin, flags, _, _] = number(&mut value)?;
        let endpoint = ip(
            &mut value,
            flags & crate::link_field::POLICY_ENDPOINT_IPV6 != 0,
        )?;
        let color = u32::from_be_bytes(number(&mut value)?);
        let asn = u32::from_be_bytes(number(&mut value)?);
        let originator = ip(
            &mut value,
            flags & crate::link_field::POLICY_ORIGINATOR_IPV6 != 0,
        )?;
        let discriminator = u32::from_be_bytes(number(&mut value)?);
        ensure!(
            value.is_empty(),
            "SR Policy Candidate Path Descriptor length does not match E/O flags"
        );
        Ok(format!("{endpoint} · Color {color} · Discriminator {discriminator} · Origin {origin} · AS {asn} {originator}"))
    }
    pub fn read(mut data: &'a [u8], vpn: bool) -> Result<Self> {
        let kind = word(&mut data)?;
        let len = word(&mut data)?;
        ensure!(data.len() == len, "invalid BGP-LS length");
        let rd = if vpn { Some(number(&mut data)?) } else { None };
        let [protocol] = number(&mut data)?;
        let identifier = u64::from_be_bytes(number(&mut data)?);
        Ok(Self {
            kind,
            rd,
            protocol,
            identifier,
            descriptors: data,
        })
    }
}

fn link_state(data: &[u8], vpn: bool, include_raw: bool) -> Result<String> {
    let LinkState {
        kind,
        protocol: proto,
        identifier,
        descriptors: data,
        ..
    } = LinkState::read(data, vpn)?;
    let name = match kind {
        link_nlri::NODE => "Node",
        link_nlri::LINK => "Link",
        link_nlri::IPV4_PREFIX => "IPv4 Prefix",
        link_nlri::IPV6_PREFIX => "IPv6 Prefix",
        link_nlri::SR_POLICY => "SR Policy Candidate Path",
        link_nlri::SRV6_SID => "SRv6 SID",
        _ => bail!("unsupported BGP-LS NLRI"),
    };
    let protocol = match proto {
        link_protocol::ISIS_L1 => "IS-IS L1",
        link_protocol::ISIS_L2 => "IS-IS L2",
        link_protocol::OSPF_V2 => "OSPFv2",
        link_protocol::DIRECT => "Direct",
        link_protocol::STATIC => "Static",
        link_protocol::OSPF_V3 => "OSPFv3",
        link_protocol::BGP => "BGP",
        link_protocol::SEGMENT_ROUTING => "Segment Routing",
        _ => bail!("unknown protocol"),
    };
    let label = if vpn { "bgp-ls-vpn" } else { "bgp-ls" };
    let mut parts = vec![
        format!("{label}:{name}"),
        format!("{protocol} id=0x{identifier:016x}"),
    ];
    parts.extend(descriptors(
        data,
        kind == link_nlri::IPV6_PREFIX,
        false,
        include_raw,
    )?);
    Ok(parts.join(" · "))
}

impl Nlri {
    pub fn evpn(&self) -> Option<Evpn<'_>> {
        (self.family.afi == afi::L2VPN && self.family.safi == safi::EVPN)
            .then(|| evpn(&self.raw).ok())
            .flatten()
    }

    pub fn sr_policy(&self) -> Option<SrPolicy> {
        let mut data = self.raw.as_slice();
        if self.family.safi != safi::SR_POLICY
            || !matches!(
                (self.family.afi, data.len()),
                (afi::IPV4, SR_POLICY_IPV4_LEN) | (afi::IPV6, SR_POLICY_IPV6_LEN)
            )
        {
            return None;
        }
        let [bits] = number(&mut data).ok()?;
        if usize::from(bits) != data.len() * OCTET_BITS {
            return None;
        }
        Some(SrPolicy {
            distinguisher: u32::from_be_bytes(number(&mut data).ok()?),
            color: u32::from_be_bytes(number(&mut data).ok()?),
            endpoint: ip(&mut data, self.family.afi == afi::IPV6).ok()?,
        })
    }

    /// Canonical route text. Keep Display as the lossless opaque key.
    pub fn display_prefix(&self) -> String {
        self.structured_prefix(true)
            .unwrap_or_else(|| self.to_string())
    }

    pub(super) fn structured_prefix(&self, include_raw: bool) -> Option<String> {
        let f = self.family;
        if let Some(detail) = self.detail() {
            return Some(detail.text());
        }
        let parsed = match (f.afi, f.safi) {
            (afi::L2VPN, safi::EVPN) => evpn(&self.raw).map(|details| details.prefix),
            (afi::IPV4 | afi::IPV6, safi::FLOWSPEC | safi::VPN_FLOWSPEC) => {
                flow(&self.raw, f.afi == afi::IPV6, f.safi == safi::VPN_FLOWSPEC)
            }
            (afi::LINK_STATE, safi::LINK_STATE | safi::LINK_STATE_VPN) => {
                link_state(&self.raw, f.safi == safi::LINK_STATE_VPN, include_raw)
            }
            _ => return None,
        };
        parsed.ok()
    }
}
