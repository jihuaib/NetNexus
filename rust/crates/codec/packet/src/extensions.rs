//! Additional fields of PMSI, Prefix-SID and BGP-LS attributes. Every TLV is
//! bounded by its outer slice. Unknown types remain visible as raw bytes.
use crate::Node;
use anyhow::Result;
use netnexus_bgp_codec::{self as wire, Attribute, LinkState};
use netnexus_wire::{number, take, word};
use std::{
    collections::HashMap,
    net::{Ipv4Addr, Ipv6Addr},
    sync::LazyLock,
};

fn behavior(code: usize) -> String {
    static NAMES: LazyLock<HashMap<usize, String>> = LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../../../../../shared/bgpSrv6EndpointBehaviors.json"
        ))
        .expect("endpoint behavior registry")
    });
    let name = NAMES.get(&code).map_or("Unknown", String::as_str);
    format!("{code} ({name})")
}

pub(super) fn render(node: &mut Node, pos: usize, attr: &Attribute) -> Result<()> {
    match (attr.code, attr.value.as_slice()) {
        (22, [flags, kind, a, b, c, rest @ ..]) => {
            let name = [
                "No tunnel information",
                "RSVP-TE P2MP LSP",
                "mLDP P2MP LSP",
                "PIM-SSM Tree",
                "PIM-SM Tree",
                "BIDIR-PIM Tree",
                "Ingress Replication",
                "mLDP MP2MP LSP",
            ]
            .get(usize::from(*kind))
            .unwrap_or(&"Unknown");
            let t = node.add("PMSI Tunnel", pos, attr.value.len(), *name)?;
            t.add("Flags", 0, 1, format!("0x{flags:02x}"))?;
            t.add("Tunnel Type", 1, 1, format!("{kind} ({name})"))?;
            t.add("MPLS Label", 2, 3, u32::from_be_bytes([0, *a, *b, *c]) >> 4)?;
            t.raw("Tunnel Identifier", 5, rest)?;
        }
        (29, bytes) => {
            let group = node.add("BGP-LS Attribute", pos, bytes.len(), "")?;
            link_tlvs(group, 0, bytes, false)?;
        }
        (35, bytes) => {
            node.add(
                "Only-To-Customer AS",
                pos,
                4,
                u32::from_be_bytes(bytes.try_into()?),
            )?;
        }
        (40, bytes) => {
            let group = node.add("PREFIX_SID", pos, bytes.len(), "")?;
            prefix_tlvs(group, 0, bytes, 0)?;
        }
        (_, bytes) => node.raw("Value", pos, bytes)?,
    }
    Ok(())
}

fn structure(group: &mut Node, start: usize, bytes: &[u8]) -> Result<()> {
    let fields = [
        "Locator Block Length",
        "Locator Node Length",
        "Function Length",
        "Argument Length",
        "Transposition Length",
        "Transposition Offset",
    ];
    for (i, (label, byte)) in fields.into_iter().zip(bytes).enumerate() {
        group.add(label, start + i, 1, *byte)?;
    }
    Ok(())
}

fn prefix_tlvs(parent: &mut Node, mut start: usize, mut bytes: &[u8], depth: u8) -> Result<()> {
    while !bytes.is_empty() {
        let (kind, mut value) = wire::read_tlv(&mut bytes)?;
        let len = value.len();
        let label = match (depth, kind) {
            (0, 1) => "Label-Index",
            (0, 3) => "Originator SRGB",
            (0, 4) => "SRv6-VPN SID (Deprecated)",
            (0, 5) => "SRv6 L3 Service",
            (0, 6) => "SRv6 L2 Service",
            (0, 7) => "SRv6 Transport",
            (1, 1) => "SRv6 SID Information",
            (2, 1) => "SRv6 SID Structure",
            _ => "Unknown",
        };
        let prefix = ["TLV", "Sub-TLV", "Sub-Sub-TLV"][usize::from(depth)];
        let node = parent.add(format!("{prefix} {kind} ({label})"), start, len + 3, "")?;
        node.add("Type", 0, 1, kind)?;
        node.add("Length", 1, 2, len)?;
        match (depth, kind) {
            (0, 1) => {
                node.add("Reserved", 3, 1, number::<1>(&mut value)?[0])?;
                node.add("Flags", 4, 2, word(&mut value)?)?;
                node.add("Label Index", 6, 4, u32::from_be_bytes(number(&mut value)?))?;
            }
            (0, 3) => {
                node.add("Flags", 3, 2, word(&mut value)?)?;
                for (i, &[a, b, c, d, e, f]) in value.as_chunks::<6>().0.iter().enumerate() {
                    let base = u32::from_be_bytes([0, a, b, c]);
                    let count = u32::from_be_bytes([0, d, e, f]);
                    let range = node.add(
                        format!("SRGB Range {}", i + 1),
                        5 + i * 6,
                        6,
                        format!("{base}+{count}"),
                    )?;
                    range.add("Start Label", 0, 3, base)?;
                    range.add("Range Size", 3, 3, count)?;
                }
            }
            (0, 4..=7) => {
                node.add("Reserved", 3, 1, number::<1>(&mut value)?[0])?;
                prefix_tlvs(node, 4, value, 1)?;
            }
            (1, 1) => {
                let info = node.add("SRv6 SID Information", 3, len, "")?;
                info.add("Reserved", 0, 1, number::<1>(&mut value)?[0])?;
                let sid = Ipv6Addr::from(number::<16>(&mut value)?).to_string();
                info.add("SRv6 SID", 1, 16, sid.clone())?;
                info.add("Flags", 17, 1, number::<1>(&mut value)?[0])?;
                let endpoint = behavior(word(&mut value)?);
                info.add("Endpoint Behavior", 18, 2, endpoint.clone())?;
                info.add("Reserved", 20, 1, number::<1>(&mut value)?[0])?;
                info.value = format!("{sid} {endpoint}").into();
                prefix_tlvs(info, 21, value, 2)?;
            }
            (2, 1) => {
                let group = node.add("SID Structure", 3, len, "")?;
                structure(group, 0, value)?;
            }
            _ => node.raw("Value", 3, value)?,
        }
        start += len + 3;
    }
    Ok(())
}

pub(super) fn link_state(node: &mut Node, mut pos: usize, bytes: &[u8], vpn: bool) -> Result<()> {
    let ls = LinkState::read(bytes, vpn)?;
    pos += 4;
    if let Some(rd) = ls.rd {
        node.add(
            "Route Distinguisher",
            pos,
            8,
            wire::distinguisher(&mut rd.as_slice())?.0,
        )?;
        pos += 8;
    }
    node.add("Protocol-ID", pos, 1, ls.protocol)?;
    node.add(
        "Identifier",
        pos + 1,
        8,
        format!("0x{:016x}", ls.identifier),
    )?;
    link_tlvs(node, pos + 9, ls.descriptors, false)
}

fn link_tlvs(parent: &mut Node, mut start: usize, mut bytes: &[u8], nested: bool) -> Result<()> {
    while !bytes.is_empty() {
        let (kind, mut value) = wire::ls_tlv(&mut bytes)?;
        let len = value.len();
        let label = match kind {
            266 => "Node MSD",
            267 => "Link MSD",
            1038 => "SRv6 Capabilities",
            1106 => "SRv6 End.X SID",
            1107 => "IS-IS SRv6 LAN End.X SID",
            1108 => "OSPFv3 SRv6 LAN End.X SID",
            1162 => "SRv6 Locator",
            1250 => "SRv6 Endpoint Behavior",
            1251 => "SRv6 BGP PeerNode SID",
            1252 => "SRv6 SID Structure",
            _ => wire::descriptor_name(kind).unwrap_or("Unknown"),
        };
        let item = parent.add(format!("TLV {kind} ({label})"), start, 4 + len, "")?;
        item.add("Type", 0, 2, kind)?;
        item.add("Length", 2, 2, len)?;
        match kind {
            256 | 257 if !nested => link_tlvs(item, 4, value, true)?,
            266 | 267 => {
                for (i, [code, val]) in value.as_chunks::<2>().0.iter().enumerate() {
                    item.add(format!("MSD {code}"), 4 + 2 * i, 2, *val)?;
                }
            }
            1038 => {
                item.add("Flags", 4, 2, word(&mut value)?)?;
            }
            1252 => structure(item, 4, value)?,
            1251 => {
                let [flags, weight, _, _] = number(&mut value)?;
                item.add("Flags", 4, 1, flags)?;
                item.add("Weight", 5, 1, weight)?;
                item.add(
                    "Peer AS Number",
                    8,
                    4,
                    u32::from_be_bytes(number(&mut value)?),
                )?;
                item.add(
                    "Peer BGP Identifier",
                    12,
                    4,
                    Ipv4Addr::from(number::<4>(&mut value)?).to_string(),
                )?;
            }
            1162 if !nested => {
                let [flags, algorithm, _, _] = number(&mut value)?;
                item.add("Flags", 4, 1, flags)?;
                item.add("Algorithm", 5, 1, algorithm)?;
                item.add("Metric", 8, 4, u32::from_be_bytes(number(&mut value)?))?;
                link_tlvs(item, 12, value, true)?;
            }
            1250 | 1106..=1108 if !nested => {
                item.add("Endpoint Behavior", 4, 2, behavior(word(&mut value)?))?;
                let [flags, algorithm] = number(&mut value)?;
                item.add("Flags", 6, 1, flags)?;
                item.add("Algorithm", 7, 1, algorithm)?;
                if kind != 1250 {
                    item.add("Weight", 8, 1, number::<2>(&mut value)?[0])?;
                    let n = match kind {
                        1107 => 6,
                        1108 => 4,
                        _ => 0,
                    };
                    if n != 0 {
                        item.raw("Neighbor ID", 10, take(&mut value, n)?)?;
                    }
                    item.add(
                        "SID",
                        10 + n,
                        16,
                        Ipv6Addr::from(number::<16>(&mut value)?).to_string(),
                    )?;
                    link_tlvs(item, 26 + n, value, true)?;
                }
            }
            _ => {
                let text = match (kind, len) {
                    (259 | 260 | 514..=516 | 1028, 4) => {
                        Ipv4Addr::from(number::<4>(&mut value)?).to_string()
                    }
                    (261 | 262 | 518 | 1029, 16) => {
                        Ipv6Addr::from(number::<16>(&mut value)?).to_string()
                    }
                    (512 | 513 | 517, 4) => u32::from_be_bytes(number(&mut value)?).to_string(),
                    (263, 2) => (word(&mut value)? & 4095).to_string(),
                    _ => hex::encode(value),
                };
                item.add("Value", 4, len, text.clone())?;
                item.value = text.into();
            }
        }
        start += 4 + len;
    }
    Ok(())
}
