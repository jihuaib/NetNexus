//! Structured fields of multiprotocol routes. The wire key remains lossless
//! even if descriptors or components are unknown to this version.
use crate::Nlri;
use anyhow::{bail, ensure, Result};
use netnexus_wire::{number, take, word};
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
        Ipv6Addr::from(number::<16>(input)?).into()
    } else {
        Ipv4Addr::from(number::<4>(input)?).into()
    })
}

fn evpn(mut data: &[u8]) -> Result<String> {
    let [kind, len] = number(&mut data)?;
    ensure!(data.len() == usize::from(len), "invalid EVPN route length");
    take(&mut data, 8)?; // RD is part of the route identity.
    let esi = if matches!(kind, 1 | 2 | 4 | 5) {
        hex(take(&mut data, 10)?, ":")
    } else {
        String::new()
    };
    let tag = if kind != 4 {
        u32::from_be_bytes(number(&mut data)?)
    } else {
        0
    };
    Ok(match kind {
        1 => format!("evpn:ad:esi={esi}:tag={tag}"),
        2 => {
            ensure!(number::<1>(&mut data)? == [48], "invalid MAC length");
            let mac = hex(take(&mut data, 6)?, ":");
            let [bits] = number(&mut data)?;
            ensure!(matches!(bits, 0 | 32 | 128), "invalid IP length");
            let mut out = format!("evpn:mac-ip:tag={tag}:mac={mac}");
            if bits != 0 {
                write!(out, ":ip={}", ip(&mut data, bits == 128)?)?;
            }
            out
        }
        3 | 4 => {
            let [bits] = number(&mut data)?;
            ensure!(matches!(bits, 32 | 128), "invalid IP length");
            let origin = ip(&mut data, bits == 128)?;
            if kind == 3 {
                format!("evpn:imet:tag={tag}:origin={origin}")
            } else {
                format!("evpn:es:esi={esi}:origin={origin}")
            }
        }
        5 => {
            ensure!(matches!(len, 34 | 58), "invalid EVPN IP prefix length");
            let [bits] = number(&mut data)?;
            Nlri::ip(ip(&mut data, len == 58)?, bits)?.to_string()
        }
        _ => bail!("unsupported EVPN route"),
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
        offset <= bits && bits <= if v6 { 128 } else { 32 },
        "invalid prefix offset or length"
    );
    let pattern = take(data, usize::from(bits - offset).div_ceil(8))?;
    let mut bytes = [0u8; 16];
    for i in 0..usize::from(bits - offset) {
        let j = i + usize::from(offset);
        bytes[j / 8] |= ((pattern[i / 8] >> (7 - i % 8)) & 1) << (7 - j % 8);
    }
    let mut text = format!("{}/{bits}", ip(&mut bytes.as_slice(), v6)?);
    if offset != 0 {
        write!(text, " offset {offset}")?;
    }
    Ok(text)
}

fn flow(mut data: &[u8], v6: bool, vpn: bool) -> Result<String> {
    let [len] = number(&mut data)?;
    if len >= 240 {
        take(&mut data, 1)?;
    }
    if vpn {
        take(&mut data, 8)?;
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
        ensure!((1..=13).contains(&kind), "invalid FlowSpec component");
        let mut text = names[usize::from(kind)].to_owned();
        if kind <= 2 {
            write!(text, "={}", prefix(&mut data, v6, true)?)?;
        } else {
            loop {
                let [op] = number(&mut data)?;
                let size = 1usize << ((op >> 4) & 3);
                let value = take(&mut data, size)?
                    .iter()
                    .fold(0u64, |n, &b| (n << 8) | u64::from(b));
                if op & 0x40 != 0 {
                    text.push_str(" and");
                }
                let symbol = if matches!(kind, 9 | 12) {
                    mask[usize::from(op & 3)]
                } else {
                    cmp[usize::from(op & 7)]
                };
                write!(text, " {symbol} {value}")?;
                if op & 128 != 0 {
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
        256 => "Local Node Descriptors",
        257 => "Remote Node Descriptors",
        258 => "Link Local/Remote IDs",
        259 => "IPv4 Interface Address",
        260 => "IPv4 Neighbor Address",
        261 => "IPv6 Interface Address",
        262 => "IPv6 Neighbor Address",
        263 => "Multi-Topology ID",
        264 => "OSPF Route Type",
        265 => "IP Reachability",
        512 => "Autonomous System",
        513 => "BGP-LS Identifier",
        514 => "OSPF Area ID",
        515 => "IGP Router ID",
        516 => "BGP Router-ID",
        517 => "Member-AS Number",
        518 => "SRv6 SID Information",
        1028 => "IPv4 Router-ID",
        1029 => "IPv6 Router-ID",
        _ => return None,
    })
}

fn descriptors(mut data: &[u8], v6: bool, child: bool) -> Result<Vec<String>> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let (kind, mut body) = ls_tlv(&mut data)?;
        let len = body.len();
        let Some(name) = descriptor_name(kind) else {
            out.push(format!("Unknown ({kind})={}", hex(body, "")));
            continue;
        };
        let value = match kind {
            256 | 257 if !child => descriptors(body, v6, true)?.join(", "),
            258 => format!(
                "{}->{}",
                u32::from_be_bytes(number(&mut body)?),
                u32::from_be_bytes(number(&mut body)?)
            ),
            259 | 260 | 514..=516 | 1028 if len == 4 => ip(&mut body, false)?.to_string(),
            261 | 262 | 518 | 1029 if len == 16 => ip(&mut body, true)?.to_string(),
            263 => (word(&mut body)? & 4095).to_string(),
            264 => number::<1>(&mut body)?[0].to_string(),
            265 => prefix(&mut body, v6, false)?,
            512 | 513 | 517 => u32::from_be_bytes(number(&mut body)?).to_string(),
            _ => hex(body, ""),
        };
        out.push(format!("{name}={value}"));
    }
    Ok(out)
}

pub struct LinkState<'a> {
    pub kind: usize,
    pub rd: Option<[u8; 8]>,
    pub protocol: u8,
    pub identifier: u64,
    pub descriptors: &'a [u8],
}

impl<'a> LinkState<'a> {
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

fn link_state(data: &[u8], vpn: bool) -> Result<String> {
    let LinkState {
        kind,
        protocol: proto,
        identifier,
        descriptors: data,
        ..
    } = LinkState::read(data, vpn)?;
    let name = match kind {
        1 => "Node",
        2 => "Link",
        3 => "IPv4 Prefix",
        4 => "IPv6 Prefix",
        5 => "SR Policy Candidate Path",
        6 => "SRv6 SID",
        _ => bail!("unsupported BGP-LS NLRI"),
    };
    let protocol = match proto {
        1 => "IS-IS L1",
        2 => "IS-IS L2",
        3 => "OSPFv2",
        4 => "Direct",
        5 => "Static",
        6 => "OSPFv3",
        7 => "BGP",
        9 => "Segment Routing",
        _ => bail!("unknown protocol"),
    };
    let label = if vpn { "bgp-ls-vpn" } else { "bgp-ls" };
    let mut parts = vec![
        format!("{label}:{name}"),
        format!("{protocol} id=0x{identifier:016x}"),
    ];
    parts.extend(descriptors(data, kind == 4, false)?);
    Ok(parts.join(" · "))
}

impl Nlri {
    pub fn sr_policy(&self) -> Option<SrPolicy> {
        let mut data = self.raw.as_slice();
        if self.family.safi != 73 || !matches!((self.family.afi, data.len()), (1, 13) | (2, 25)) {
            return None;
        }
        let [bits] = number(&mut data).ok()?;
        if usize::from(bits) != data.len() * 8 {
            return None;
        }
        Some(SrPolicy {
            distinguisher: u32::from_be_bytes(number(&mut data).ok()?),
            color: u32::from_be_bytes(number(&mut data).ok()?),
            endpoint: ip(&mut data, self.family.afi == 2).ok()?,
        })
    }

    /// Canonical route text. Keep Display as the lossless opaque key.
    pub fn display_prefix(&self) -> String {
        let f = self.family;
        if let Some(detail) = self.detail() {
            return detail.text();
        }
        let parsed = match (f.afi, f.safi) {
            (25, 70) => evpn(&self.raw),
            (1 | 2, 133 | 134) => flow(&self.raw, f.afi == 2, f.safi == 134),
            (16388, 71 | 72) => link_state(&self.raw, f.safi == 72),
            _ => return self.to_string(),
        };
        parsed.unwrap_or_else(|_| self.to_string())
    }
}
