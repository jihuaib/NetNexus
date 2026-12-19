//! Project the ordered wire attributes into the packet viewer. Never decode an
//! attribute past its declared end, including for embedded MP_REACH records.
use crate::{bgp, community, Node};
use anyhow::Result;
use netnexus_bgp_codec::{self as wire, AttributeRef, Context, Origin, TunnelField, TunnelTlv};

fn name(code: u8) -> &'static str {
    match code {
        1 => "ORIGIN",
        2 => "AS_PATH",
        3 => "NEXT_HOP",
        4 => "MULTI_EXIT_DISC",
        5 => "LOCAL_PREF",
        6 => "ATOMIC_AGGREGATE",
        7 => "AGGREGATOR",
        8 => "COMMUNITY",
        9 => "ORIGINATOR_ID",
        10 => "CLUSTER_LIST",
        14 => "MP_REACH_NLRI",
        15 => "MP_UNREACH_NLRI",
        16 => "EXTENDED_COMMUNITIES",
        17 => "AS4_PATH",
        18 => "AS4_AGGREGATOR",
        22 => "PMSI_TUNNEL",
        23 => "TUNNEL_ENCAPSULATION",
        29 => "BGP_LS",
        32 => "LARGE_COMMUNITIES",
        35 => "OTC",
        40 => "PREFIX_SID",
        _ => "UNKNOWN",
    }
}

pub(super) fn render(
    group: &mut Node,
    mut bytes: &[u8],
    ctx: &Context,
    marked: bool,
) -> Result<()> {
    while !bytes.is_empty() {
        let start = group.length - bytes.len();
        let record = bytes;
        let Ok(attr) = AttributeRef::read(&mut bytes) else {
            group.add(
                "Malformed Attribute Header",
                start,
                record.len(),
                "Truncated",
            )?;
            break;
        };
        let len = record.len() - bytes.len();
        let AttributeRef { flags, code, value } = attr;
        let pos = len - value.len();
        let label = name(code);
        let node = group.add(
            format!("Attribute (Type: {code} - {label})"),
            start,
            len,
            "",
        )?;
        let flags_text = ["OPTIONAL", "TRANSITIVE", "PARTIAL", "EXTENDED_LENGTH"]
            .into_iter()
            .enumerate()
            .filter_map(|(i, name)| (flags & (0x80 >> i) != 0).then_some(name))
            .collect::<Vec<_>>()
            .join("|");
        node.add("Flags", 0, 1, format!("0x{flags:x} ({flags_text})"))?;
        node.add("Type", 1, 1, format!("{code} ({label})"))?;
        node.add("Length", 2, pos - 2, value.len())?;
        if let Err(err) = fields(node, &record[..len], attr, ctx, marked) {
            node.add(
                "Malformed Attribute Value",
                pos,
                value.len(),
                err.to_string(),
            )?;
        }
    }
    Ok(())
}

fn fields(
    node: &mut Node,
    record: &[u8],
    attr: AttributeRef,
    ctx: &Context,
    marked: bool,
) -> Result<()> {
    let AttributeRef { code, value, .. } = attr;
    let size = value.len();
    let pos = record.len() - size;
    if matches!(code, 14 | 15) {
        let mp = node.add(name(code), pos, size, "")?;
        return bgp::multiprotocol(mp, value, ctx, marked, code == 15);
    }
    if matches!(code, 2 | 17) {
        let path = node.add(name(code), pos, size, "")?;
        return as_path(path, value, ctx.four_octet_asns, code == 17);
    }
    // Standalone captures may predate four-octet ASNs. An AGGREGATOR
    // explicitly identifies the width via its own wire length.
    let legacy = Context {
        four_octet_asns: size == 8,
        add_path: vec![],
    };
    let a = wire::decode_attributes(record, if code == 7 { &legacy } else { ctx })?;
    if let Some(origin) = a.origin {
        let text = match origin {
            Origin::Igp => "0 (IGP)",
            Origin::Egp => "1 (EGP)",
            Origin::Incomplete => "2 (INCOMPLETE)",
        };
        node.add("Value", pos, size, text)?;
    } else if let Some(hop) = a.next_hop {
        node.add("Next Hop", pos, size, hop.to_string())?;
    } else if let Some(med) = a.med {
        node.add("MED", pos, size, med)?;
    } else if let Some(pref) = a.local_pref {
        node.add("Local Preference", pos, size, pref)?;
    } else if a.atomic_aggregate {
        node.add("Atomic Aggregate", pos, size, "Present")?;
    } else if let Some(ip) = a.originator_id {
        node.add("Originator ID", pos, size, ip.to_string())?;
    } else if matches!(code, 7 | 18) {
        let (asn, ip) = if let Some(agg) = a.aggregator {
            agg
        } else {
            // AS4_AGGREGATOR is not retained in normalized standalone attributes.
            let [a, b, c, d, e, f, g, h] = <[u8; 8]>::try_from(value)?;
            (
                u32::from_be_bytes([a, b, c, d]),
                std::net::Ipv4Addr::new(e, f, g, h),
            )
        };
        let label = if code == 7 {
            "Aggregator"
        } else {
            "AS4 Aggregator"
        };
        let item = node.add(label, pos, size, format!("AS: {asn}, IP: {ip}"))?;
        item.add("AS", 0, size - 4, asn)?;
        item.add("IP", size - 4, 4, ip.to_string())?;
    } else if code == 8 {
        let list = node.add("Communities", pos, size, "")?;
        for (i, v) in a.communities.iter().enumerate() {
            let high = v >> 16;
            let low = v & 65535;
            let community = list.add(
                format!("Community {}", i + 1),
                i * 4,
                4,
                format!("{high}:{low}"),
            )?;
            community.add("High-order", 0, 2, high)?;
            community.add("Low-order", 2, 2, low)?;
            if let Some(known) = community::standard(*v) {
                community.value = format!("{high}:{low} ({known})").into();
                community.add("Name", 0, 4, known)?;
            }
        }
        summarize(list);
    } else if code == 10 {
        let list = node.add("Cluster List", pos, size, "")?;
        for (i, ip) in a.cluster_list.iter().enumerate() {
            list.add(format!("Cluster ID {}", i + 1), i * 4, 4, ip.to_string())?;
        }
        summarize(list);
    } else if code == 16 {
        let list = node.add("Extended Communities", pos, size, "")?;
        for (i, raw) in a.extended_communities.iter().enumerate() {
            let ext = list.add(format!("Extended Community {}", i + 1), i * 8, 8, "")?;
            community::extended(ext, raw)?;
        }
        summarize(list);
    } else if code == 32 {
        let list = node.add("Large Communities", pos, size, "")?;
        for (i, [global, a, b]) in a.large_communities.iter().enumerate() {
            list.add(
                format!("Large Community {}", i + 1),
                i * 12,
                12,
                format!("{global}:{a}:{b}"),
            )?;
        }
        summarize(list);
    } else if let Some(attr) = a.unknown.first() {
        if let Some(tunnels) = attr.tunnel_encapsulation() {
            let list = node.add("Tunnel Encapsulation", pos, size, "")?;
            if tunnels.valid {
                tunnel_list(list, &tunnels.tlvs, 0)?;
                summarize(list);
            } else {
                list.raw("Malformed TLV", 0, value)?;
            }
        } else {
            crate::extensions::render(node, pos, attr)?;
        }
    } else {
        node.raw("Value", pos, value)?;
    }
    Ok(())
}

fn summarize(node: &mut Node) {
    node.value = node
        .children
        .iter()
        .filter_map(|n| n.value.as_str())
        .collect::<Vec<_>>()
        .join(", ")
        .into();
}

fn as_path(node: &mut Node, value: &[u8], mut wide: bool, as4: bool) -> Result<()> {
    wide |= as4;
    let segments = match wire::read_path(value, wide) {
        Err(_) if !as4 => {
            wide = !wide;
            wire::read_path(value, wide)?
        }
        result => result?,
    };
    let width = if wide { 4 } else { 2 };
    let mut pos = 0;
    for (i, segment) in segments.iter().enumerate() {
        let kind = segment.kind;
        let label = [
            "",
            "AS_SET",
            "AS_SEQUENCE",
            "AS_CONFED_SEQUENCE",
            "AS_CONFED_SET",
        ][usize::from(kind)];
        let len = 2 + segment.asns.len() * width;
        let text = segment
            .asns
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(" ");
        let item = node.add(
            format!("Segment {} ({label})", i + 1),
            pos,
            len,
            format!("{label}: {text}"),
        )?;
        item.add("Type", 0, 1, format!("{kind} ({label})"))?;
        item.add("Length", 1, 1, segment.asns.len())?;
        for (j, n) in segment.asns.iter().enumerate() {
            item.add(format!("AS{}", j + 1), 2 + j * width, width, *n)?;
        }
        pos += len;
    }
    summarize(node);
    Ok(())
}

fn tunnel_list(parent: &mut Node, list: &[TunnelTlv], depth: usize) -> Result<()> {
    let mut pos = usize::from(depth == 2);
    for (i, tlv) in list.iter().enumerate() {
        let type_len = if depth == 0 { 2 } else { 1 };
        let len_len = if depth == 0 || (depth == 1 && tlv.kind >= 128) {
            2
        } else {
            1
        };
        let header = type_len + len_len;
        let title = if depth == 0 {
            format!("Tunnel TLV {}", i + 1)
        } else {
            tlv.name.into()
        };
        let name = if depth == 0 {
            community::tunnel(tlv.kind)
        } else {
            tlv.name
        };
        let text = match &tlv.value {
            _ if depth == 0 => name.into(),
            TunnelField::Raw(bytes) => hex::encode(bytes),
            TunnelField::Number(n) => n.to_string(),
            TunnelField::Sid(sid) => sid.to_string(),
            TunnelField::Text(s) => s.clone(),
            TunnelField::Empty => tlv.name.into(),
        };
        let node = parent.add(title, pos, header + tlv.length, text)?;
        node.add(
            if depth == 0 { "Tunnel Type" } else { "Type" },
            0,
            type_len,
            format!("{} ({})", tlv.kind, name),
        )?;
        node.add("Length", type_len, len_len, tlv.length)?;
        if !tlv.sub_tlvs.is_empty() {
            let group = node.add("Sub-TLVs", header, tlv.length, "")?;
            tunnel_list(group, &tlv.sub_tlvs, depth + 1)?;
        }
        pos += header + tlv.length;
    }
    Ok(())
}
