//! Additional fields of PMSI, Prefix-SID and BGP-LS attributes. Every TLV is
//! bounded by its outer slice. Unknown types remain visible as raw bytes.
use crate::Node;
use anyhow::Result;
use netnexus_bgp_codec::{
    self as wire, attr, link_tlv as ls, mpls, prefix_sid as sid, Attribute, LinkState, IPV4_LEN,
    IPV6_LEN, RD_LEN,
};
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
        (attr::PMSI_TUNNEL, [flags, kind, a, b, c, rest @ ..]) => {
            const PMSI_LABEL_OFFSET: usize = 2;
            let name = wire::summary::pmsi_name(*kind);
            let t = node.add("PMSI Tunnel", pos, attr.value.len(), name)?;
            t.add("Flags", 0, 1, format!("0x{flags:02x}"))?;
            t.add("Tunnel Type", 1, 1, format!("{kind} ({name})"))?;
            t.add(
                "MPLS Label",
                PMSI_LABEL_OFFSET,
                mpls::LABEL_LEN,
                u32::from_be_bytes([0, *a, *b, *c]) >> mpls::LABEL_SHIFT,
            )?;
            t.raw(
                "Tunnel Identifier",
                PMSI_LABEL_OFFSET + mpls::LABEL_LEN,
                rest,
            )?;
        }
        (attr::LINK_STATE, bytes) => {
            let group = node.add("BGP-LS Attribute", pos, bytes.len(), "")?;
            link_tlvs(group, 0, bytes, false)?;
        }
        (attr::OTC, bytes) => {
            node.add(
                "Only-To-Customer AS",
                pos,
                size_of::<u32>(),
                u32::from_be_bytes(bytes.try_into()?),
            )?;
        }
        (attr::PREFIX_SID, bytes) => {
            let group = node.add("PREFIX_SID", pos, bytes.len(), "")?;
            prefix_tlvs(group, 0, bytes, sid::TLV_DEPTH)?;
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
    const SID_FLAGS_OFFSET: usize = 1 + IPV6_LEN;
    const BEHAVIOR_OFFSET: usize = SID_FLAGS_OFFSET + 1;
    const RESERVED_OFFSET: usize = BEHAVIOR_OFFSET + size_of::<u16>();
    while !bytes.is_empty() {
        let (kind, mut value) = wire::read_tlv(&mut bytes)?;
        let len = value.len();
        let label = wire::summary::prefix_sid_name(depth, kind);
        let prefix = ["TLV", "Sub-TLV", "Sub-Sub-TLV"][usize::from(depth)];
        let node = parent.add(
            format!("{prefix} {kind} ({label})"),
            start,
            len + sid::HEADER_LEN,
            "",
        )?;
        node.add("Type", 0, 1, kind)?;
        node.add("Length", 1, size_of::<u16>(), len)?;
        match (depth, kind) {
            (sid::TLV_DEPTH, sid::LABEL_INDEX) => {
                node.add("Reserved", sid::HEADER_LEN, 1, number::<1>(&mut value)?[0])?;
                node.add(
                    "Flags",
                    sid::HEADER_LEN + 1,
                    size_of::<u16>(),
                    word(&mut value)?,
                )?;
                node.add(
                    "Label Index",
                    sid::HEADER_LEN + 1 + size_of::<u16>(),
                    size_of::<u32>(),
                    u32::from_be_bytes(number(&mut value)?),
                )?;
            }
            (sid::TLV_DEPTH, sid::ORIGINATOR_SRGB) => {
                node.add(
                    "Flags",
                    sid::HEADER_LEN,
                    size_of::<u16>(),
                    word(&mut value)?,
                )?;
                for (i, &[a, b, c, d, e, f]) in value
                    .as_chunks::<{ sid::SRGB_RANGE_LEN }>()
                    .0
                    .iter()
                    .enumerate()
                {
                    let base = u32::from_be_bytes([0, a, b, c]);
                    let count = u32::from_be_bytes([0, d, e, f]);
                    let range = node.add(
                        format!("SRGB Range {}", i + 1),
                        sid::HEADER_LEN + size_of::<u16>() + i * sid::SRGB_RANGE_LEN,
                        sid::SRGB_RANGE_LEN,
                        format!("{base}+{count}"),
                    )?;
                    range.add("Start Label", 0, mpls::LABEL_LEN, base)?;
                    range.add("Range Size", mpls::LABEL_LEN, mpls::LABEL_LEN, count)?;
                }
            }
            (sid::TLV_DEPTH, sid::SRV6_VPN..=sid::SRV6_TRANSPORT) => {
                node.add("Reserved", sid::HEADER_LEN, 1, number::<1>(&mut value)?[0])?;
                prefix_tlvs(node, sid::HEADER_LEN + 1, value, sid::SUB_TLV_DEPTH)?;
            }
            (sid::SUB_TLV_DEPTH, sid::SID_INFO) => {
                let info = node.add("SRv6 SID Information", sid::HEADER_LEN, len, "")?;
                info.add("Reserved", 0, 1, number::<1>(&mut value)?[0])?;
                let sid = Ipv6Addr::from(number::<IPV6_LEN>(&mut value)?).to_string();
                info.add("SRv6 SID", 1, IPV6_LEN, sid.clone())?;
                info.add("Flags", SID_FLAGS_OFFSET, 1, number::<1>(&mut value)?[0])?;
                let endpoint = behavior(word(&mut value)?);
                info.add(
                    "Endpoint Behavior",
                    BEHAVIOR_OFFSET,
                    size_of::<u16>(),
                    endpoint.clone(),
                )?;
                info.add("Reserved", RESERVED_OFFSET, 1, number::<1>(&mut value)?[0])?;
                info.value = format!("{sid} {endpoint}").into();
                prefix_tlvs(info, RESERVED_OFFSET + 1, value, sid::SUB_SUB_TLV_DEPTH)?;
            }
            (sid::SUB_SUB_TLV_DEPTH, sid::SID_STRUCTURE) => {
                let group = node.add("SID Structure", sid::HEADER_LEN, len, "")?;
                structure(group, 0, value)?;
            }
            _ => node.raw("Value", sid::HEADER_LEN, value)?,
        }
        start += len + sid::HEADER_LEN;
    }
    Ok(())
}

pub(super) fn link_state(node: &mut Node, mut pos: usize, bytes: &[u8], vpn: bool) -> Result<()> {
    let ls = LinkState::read(bytes, vpn)?;
    pos += ls::HEADER_LEN;
    if let Some(rd) = ls.rd {
        node.add(
            "Route Distinguisher",
            pos,
            RD_LEN,
            wire::distinguisher(&mut rd.as_slice())?.0,
        )?;
        pos += wire::RD_LEN;
    }
    node.add("Protocol-ID", pos, 1, ls.protocol)?;
    node.add(
        "Identifier",
        pos + 1,
        size_of::<u64>(),
        format!("0x{:016x}", ls.identifier),
    )?;
    link_tlvs(node, pos + 1 + size_of::<u64>(), ls.descriptors, false)
}

fn link_tlvs(parent: &mut Node, mut start: usize, mut bytes: &[u8], nested: bool) -> Result<()> {
    const NUMBER_LEN: usize = size_of::<u32>();
    const TOPOLOGY_LEN: usize = size_of::<u16>();
    const AFTER_FLAGS: usize = ls::HEADER_LEN + size_of::<u32>();
    const AFTER_METRIC: usize = AFTER_FLAGS + size_of::<u32>();
    const NEIGHBOR_OFFSET: usize = AFTER_FLAGS + size_of::<u16>();
    const ISIS_SYSTEM_ID_LEN: usize = 6;
    while !bytes.is_empty() {
        let (kind, mut value) = wire::ls_tlv(&mut bytes)?;
        let len = value.len();
        let label = wire::summary::link_tlv_name(kind);
        let item = parent.add(
            format!("TLV {kind} ({label})"),
            start,
            ls::HEADER_LEN + len,
            "",
        )?;
        item.add("Type", 0, size_of::<u16>(), kind)?;
        item.add("Length", size_of::<u16>(), size_of::<u16>(), len)?;
        match kind {
            ls::LOCAL_NODE | ls::REMOTE_NODE if !nested => {
                link_tlvs(item, ls::HEADER_LEN, value, true)?
            }
            ls::NODE_MSD | ls::LINK_MSD => {
                for (i, [code, val]) in value
                    .as_chunks::<{ ls::MSD_PAIR_LEN }>()
                    .0
                    .iter()
                    .enumerate()
                {
                    item.add(
                        format!("MSD {code}"),
                        ls::HEADER_LEN + ls::MSD_PAIR_LEN * i,
                        ls::MSD_PAIR_LEN,
                        *val,
                    )?;
                }
            }
            ls::SRV6_CAPABILITIES => {
                item.add("Flags", ls::HEADER_LEN, size_of::<u16>(), word(&mut value)?)?;
            }
            ls::SID_STRUCTURE => structure(item, ls::HEADER_LEN, value)?,
            ls::PEER_NODE_SID => {
                let [flags, weight, _, _] = number(&mut value)?;
                item.add("Flags", ls::HEADER_LEN, 1, flags)?;
                item.add("Weight", ls::HEADER_LEN + 1, 1, weight)?;
                item.add(
                    "Peer AS Number",
                    AFTER_FLAGS,
                    size_of::<u32>(),
                    u32::from_be_bytes(number(&mut value)?),
                )?;
                item.add(
                    "Peer BGP Identifier",
                    AFTER_FLAGS + size_of::<u32>(),
                    IPV4_LEN,
                    Ipv4Addr::from(number::<IPV4_LEN>(&mut value)?).to_string(),
                )?;
            }
            ls::SRV6_LOCATOR if !nested => {
                let [flags, algorithm, _, _] = number(&mut value)?;
                item.add("Flags", ls::HEADER_LEN, 1, flags)?;
                item.add("Algorithm", ls::HEADER_LEN + 1, 1, algorithm)?;
                item.add(
                    "Metric",
                    AFTER_FLAGS,
                    size_of::<u32>(),
                    u32::from_be_bytes(number(&mut value)?),
                )?;
                link_tlvs(item, AFTER_METRIC, value, true)?;
            }
            ls::ENDPOINT_BEHAVIOR | ls::SRV6_END_X..=ls::OSPF_LAN_END_X if !nested => {
                item.add(
                    "Endpoint Behavior",
                    ls::HEADER_LEN,
                    size_of::<u16>(),
                    behavior(word(&mut value)?),
                )?;
                let [flags, algorithm] = number(&mut value)?;
                item.add("Flags", ls::HEADER_LEN + size_of::<u16>(), 1, flags)?;
                item.add(
                    "Algorithm",
                    ls::HEADER_LEN + size_of::<u16>() + 1,
                    1,
                    algorithm,
                )?;
                if kind != ls::ENDPOINT_BEHAVIOR {
                    item.add(
                        "Weight",
                        AFTER_FLAGS,
                        1,
                        number::<{ size_of::<u16>() }>(&mut value)?[0],
                    )?;
                    let n = match kind {
                        ls::ISIS_LAN_END_X => ISIS_SYSTEM_ID_LEN,
                        ls::OSPF_LAN_END_X => IPV4_LEN,
                        _ => 0,
                    };
                    if n != 0 {
                        item.raw("Neighbor ID", NEIGHBOR_OFFSET, take(&mut value, n)?)?;
                    }
                    item.add(
                        "SID",
                        NEIGHBOR_OFFSET + n,
                        IPV6_LEN,
                        Ipv6Addr::from(number::<IPV6_LEN>(&mut value)?).to_string(),
                    )?;
                    link_tlvs(item, NEIGHBOR_OFFSET + n + IPV6_LEN, value, true)?;
                }
            }
            _ => {
                let text = match (kind, len) {
                    (
                        ls::IPV4_INTERFACE
                        | ls::IPV4_NEIGHBOR
                        | ls::OSPF_AREA_ID..=ls::BGP_ROUTER_ID
                        | ls::IPV4_ROUTER_ID,
                        IPV4_LEN,
                    ) => Ipv4Addr::from(number::<IPV4_LEN>(&mut value)?).to_string(),
                    (
                        ls::IPV6_INTERFACE
                        | ls::IPV6_NEIGHBOR
                        | ls::SRV6_SID_INFO
                        | ls::IPV6_ROUTER_ID,
                        IPV6_LEN,
                    ) => Ipv6Addr::from(number::<IPV6_LEN>(&mut value)?).to_string(),
                    (ls::AUTONOMOUS_SYSTEM | ls::BGP_LS_ID | ls::MEMBER_AS, NUMBER_LEN) => {
                        u32::from_be_bytes(number(&mut value)?).to_string()
                    }
                    (ls::MULTI_TOPOLOGY, TOPOLOGY_LEN) => {
                        (word(&mut value)? & ls::MULTI_TOPOLOGY_MASK).to_string()
                    }
                    _ => hex::encode(value),
                };
                item.add("Value", ls::HEADER_LEN, len, text.clone())?;
                item.value = text.into();
            }
        }
        start += ls::HEADER_LEN + len;
    }
    Ok(())
}
