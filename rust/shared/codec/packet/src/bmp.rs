//! BMP tree projection. Peer negotiation is scoped to the current capture.
use crate::{bgp, Node};
use anyhow::Result;
use netnexus_bgp_codec::{self as bgp_wire, Context, Negotiated, Open};
use netnexus_bmp_codec::{self as wire, Body, Peer, Tlv};
use std::{collections::HashMap, net::IpAddr};

type PeerKey = (u8, [u8; 8], IpAddr, u32);
pub(super) type Peers = HashMap<PeerKey, Negotiated>;

fn peer_header(parent: &mut Node, peer: Peer, frame: &[u8]) -> Result<()> {
    let name = ["Global", "L3VPN", "Local", "Local RIB"]
        .get(usize::from(peer.peer_type))
        .unwrap_or(&"Unknown");
    let rd = bgp_wire::distinguisher(&mut peer.distinguisher.as_slice())?.0;
    let header = parent.add(
        "Per-Peer Header",
        6,
        42,
        format!("{name} {} AS{} RD={rd}", peer.address, peer.asn),
    )?;
    header.add("Peer Type", 0, 1, format!("{} ({name})", peer.peer_type))?;
    header.add("Peer Flags", 1, 1, format!("0x{:02x}", peer.raw_flags))?;
    header.add("Peer Distinguisher", 2, 8, rd)?;
    if peer.peer_type != 3 && peer.address.is_ipv4() {
        header.raw("IPv4 Address Padding", 10, &frame[16..28])?;
        header.add("Peer Address", 22, 4, peer.address.to_string())?;
    } else {
        header.add("Peer Address", 10, 16, peer.address.to_string())?;
    }
    header.add("Peer AS", 26, 4, peer.asn)?;
    header.add("Peer BGP ID", 30, 4, peer.bgp_identifier.to_string())?;
    header.add("Timestamp Seconds", 34, 4, peer.timestamp_seconds)?;
    header.add("Timestamp Microseconds", 38, 4, peer.timestamp_microseconds)?;
    Ok(())
}

pub(super) fn message(
    root: &mut Node,
    start: usize,
    frame: &[u8],
    peers: &mut Peers,
) -> Result<()> {
    let message = wire::inspect_message(frame)?;
    let version = message.version;
    let kind = frame[5];
    let name = [
        "ROUTE_MONITORING",
        "STATISTICS_REPORT",
        "PEER_DOWN_NOTIFICATION",
        "PEER_UP_NOTIFICATION",
        "INITIATION",
        "TERMINATION",
        "ROUTE_MIRRORING",
    ]
    .get(usize::from(kind))
    .unwrap_or(&"Unknown");
    let node = root.add(
        "BMP Packet",
        start,
        frame.len(),
        format!("BMPv{version} {name}"),
    )?;
    let common = node.add("Common Header", 0, 6, "")?;
    common.add("Version", 0, 1, version)?;
    common.add("Length", 1, 4, frame.len())?;
    common.add("Message Type", 5, 1, format!("{kind} ({name})"))?;
    let mut ctx = Context::default();
    let key = message
        .peer
        .map(|p| (p.peer_type, p.distinguisher, p.address, p.asn));
    if let (Some(peer), Some(id)) = (message.peer, key) {
        peer_header(node, peer, frame)?;
        if let Some(negotiated) = peers.get(&id) {
            ctx = if peer.flags & 0x10 != 0 {
                &negotiated.send
            } else {
                &negotiated.receive
            }
            .clone();
        }
        if peer.peer_type != 3 && peer.flags & 0x20 != 0 {
            ctx.four_octet_asns = false;
        }
    }
    match message.body {
        Body::PeerUp {
            local_address,
            local_port,
            remote_port,
            sent,
            received,
            tlvs,
        } => {
            node.add("Local Address", 48, 16, local_address.to_string())?;
            node.add("Local Port", 64, 2, local_port)?;
            node.add("Remote Port", 66, 2, remote_port)?;
            let mut pos = 68;
            for label in ["Sent BGP OPEN", "Received BGP OPEN"] {
                if !frame[pos..].starts_with(&[255; 16]) {
                    break;
                }
                let size = bgp_wire::frame_length(&frame[pos..])?;
                embedded(node, pos, label, &frame[pos..pos + size], &ctx, false)?;
                pos += size;
            }
            if let Some(id) = key {
                peers.insert(id, sent.negotiate(&received));
            }
            records(node, pos, kind, &tlvs, &mut ctx, &[])?;
        }
        Body::PeerDown { reason, data } => {
            if let Some(id) = key {
                peers.remove(&id);
            }
            let text = [
                "Unknown",
                "Local system closed with notification",
                "Local system closed without notification",
                "Remote system closed with notification",
                "Remote system closed without notification",
                "Peer de-configured",
                "Local system closed with TLV",
            ]
            .get(usize::from(reason))
            .unwrap_or(&"Unknown");
            node.add("Reason", 48, 1, format!("{reason} ({text})"))?;
            let mut pos = 49;
            if matches!(reason, 1 | 3) {
                let size = bgp_wire::frame_length(&data)?;
                embedded(node, pos, "BGP Notification", &data[..size], &ctx, false)?;
                pos += size;
            } else if reason == 2 {
                node.add(
                    "FSM Event Code",
                    pos,
                    2,
                    u16::from_be_bytes([data[0], data[1]]),
                )?;
                pos += 2;
            }
            records(node, pos, kind, &message.tlvs, &mut ctx, &[])?;
        }
        Body::Initiation(tlvs) | Body::Termination(tlvs) => {
            peers.clear();
            records(node, 6, kind, &tlvs, &mut ctx, &[])?;
        }
        Body::RouteMonitoring { messages, tlvs } => {
            if version == 3 {
                let mut pos = 48;
                for packet in messages {
                    embedded(node, pos, "BGP Message", &packet, &ctx, false)?;
                    pos += packet.len();
                }
            } else {
                records(node, 48, kind, &tlvs, &mut ctx, &[])?;
            }
        }
        Body::RouteMirroring(tlvs) => records(node, 48, kind, &tlvs, &mut ctx, &[])?,
        Body::Statistics(stats) if message.tlvs.is_empty() => {
            statistics(node, 48, node.length - 48, &stats)?
        }
        Body::Statistics(stats) => records(node, 48, kind, &message.tlvs, &mut ctx, &stats)?,
        Body::Unknown { data, .. } => node.raw("Payload", 6, &data)?,
    }
    Ok(())
}

fn embedded(
    parent: &mut Node,
    mut pos: usize,
    label: &str,
    mut data: &[u8],
    ctx: &Context,
    marked: bool,
) -> Result<()> {
    let mut context = ctx.clone();
    loop {
        let size = match bgp_wire::monitored_frame_length(data) {
            Ok(size) if size <= data.len() => size,
            result => {
                let text = match result {
                    Ok(expected) => format!(
                        "Incomplete packet: expected {expected} bytes, got {}",
                        data.len()
                    ),
                    Err(e) => e.to_string(),
                };
                parent.add(label, pos, data.len(), text)?;
                break;
            }
        };
        let child = parent.add(label, pos, size, "")?;
        if let Err(err) = bgp::message(child, 0, &data[..size], &mut context, marked) {
            child.value = err.to_string().into();
        }
        pos += size;
        data = &data[size..];
        if data.is_empty() {
            break;
        }
    }
    Ok(())
}

fn tlv_name(kind: u8, code: u16, indexed: bool, legacy: bool) -> &'static str {
    match (kind, code) {
        (4, 0) => "String",
        (4, 1) => "sysDescr",
        (4, 2) => "sysName",
        (4, 3) => "VRF/Table Name",
        (5, 0) => "String",
        (5, 1) => "Reason",
        (1, 1) => "Stats",
        (2 | 3, 3) if !indexed => "VRF/Table Name",
        (6, 0) => "BGP Message",
        (0 | 6, 1) if legacy => "Stateless Parsing",
        (0 | 6, 4) if legacy => "BGP Message",
        (0 | 6, 5) if legacy => "Path Marking",
        (0 | 6, 4) => "Group",
        (0 | 2 | 3 | 6, 5) => "VRF/Table Name",
        (0 | 6, 6) => "Stateless Parsing",
        (0 | 6, 7) => "BGP Message",
        (0 | 6, 8) => "Path Marking",
        (_, 1) => "Sequence Number",
        (_, 2) => "Extended Flags",
        (_, 3) => "Timestamp",
        _ => "Unknown",
    }
}

fn records(
    parent: &mut Node,
    start: usize,
    kind: u8,
    tlvs: &[Tlv],
    ctx: &mut Context,
    stats: &[Tlv],
) -> Result<()> {
    let list = parent.add("TLVs", start, parent.length - start, "")?;
    let legacy = matches!(kind, 0 | 6)
        && !tlvs.iter().any(|t| t.kind == 7)
        && tlvs
            .iter()
            .any(|t| t.kind == 4 && t.value.starts_with(&[255; 16]));
    let indexed = tlvs.iter().any(|t| t.index.is_some());
    let marked = wire::marked_add_path(tlvs, if legacy { 5 } else { 8 });
    if matches!(kind, 0 | 6) {
        for tlv in tlvs
            .iter()
            .filter(|t| t.enterprise.is_none() && t.kind == if legacy { 1 } else { 6 })
        {
            if let Ok(open) = Open::decode_capabilities(&tlv.value) {
                ctx.add_path
                    .extend(open.add_path.into_iter().map(|(family, _)| family));
            }
        }
        ctx.add_path.sort_unstable();
        ctx.add_path.dedup();
    }
    let mut pos = 0;
    for (i, t) in tlvs.iter().enumerate() {
        let value = &t.value;
        let len = value.len() + if t.enterprise.is_some() { 4 } else { 0 };
        let header = if t.index.is_some() { 6 } else { 4 };
        let size = header + len;
        let name = if t.enterprise.is_some() {
            "Enterprise"
        } else {
            tlv_name(kind, t.kind, indexed, legacy)
        };
        let item = list.add(format!("TLV {}: {name}", i + 1), pos, size, "")?;
        let raw = t.kind | if t.enterprise.is_some() { 0x8000 } else { 0 };
        item.add("Raw Type", 0, 2, format!("0x{raw:04x}"))?;
        item.add("Type", 0, 2, format!("{} ({name})", t.kind))?;
        item.add("Length", 2, 2, len)?;
        if let Some(index) = t.index {
            item.add(
                "Index",
                4,
                2,
                format!("{index}{}", if t.group { " (group)" } else { "" }),
            )?;
        }
        if let Some(enterprise) = t.enterprise {
            item.add("Enterprise Number", header, 4, enterprise)?;
        }
        let off = size - value.len();
        match name {
            "BGP Message" => embedded(item, off, name, value, ctx, marked)?,
            "Stateless Parsing" => {
                let caps = item.add("Capabilities", off, value.len(), "")?;
                bgp::capabilities(caps, value)?;
            }
            "Path Marking" if value.len() >= 4 => {
                item.add(
                    "Path Status",
                    off,
                    4,
                    format!("0x{}", hex::encode(&value[..4])),
                )?;
                if value.len() >= 6 {
                    item.add(
                        "Path Status Reason",
                        off + 4,
                        2,
                        u16::from_be_bytes([value[4], value[5]]),
                    )?;
                }
            }
            "Stats" => statistics(item, off, value.len(), stats)?,
            _ => {
                item.raw("Value", off, value)?;
                if matches!(name, "String" | "sysDescr" | "sysName" | "VRF/Table Name") {
                    item.value = String::from_utf8_lossy(value).into_owned().into();
                }
            }
        }
        pos += size;
    }
    Ok(())
}

fn statistics(parent: &mut Node, start: usize, length: usize, stats: &[Tlv]) -> Result<()> {
    let group = parent.add("Stats", start, length, "")?;
    group.add("Count", 0, 4, stats.len())?;
    let mut pos = 4;
    for (i, stat) in stats.iter().enumerate() {
        let size = 4 + stat.value.len();
        let item = group.add(format!("Statistic {}", i + 1), pos, size, "")?;
        item.add("Type", 0, 2, stat.kind)?;
        item.add("Length", 2, 2, stat.value.len())?;
        item.raw("Value", 4, &stat.value)?;
        pos += size;
    }
    Ok(())
}
