//! BMP tree projection. Peer negotiation is scoped to the current capture.
use crate::{bgp, Node};
use anyhow::Result;
use netnexus_bgp_codec::{self as bgp_wire, Context, Negotiated, Open};
use netnexus_bmp_codec::{
    self as wire, message, peer_down, peer_field as field, peer_flags, peer_type,
    peer_up_field as up, tlv_type, Body, Peer, Tlv, PATH_REASON_LEN, PATH_STATUS_LEN,
    PEER_BODY_OFFSET, TLV_HEADER_LEN,
};
use std::{collections::HashMap, net::IpAddr};

type PeerKey = (u8, [u8; wire::PEER_DISTINGUISHER_LEN], IpAddr, u32);
pub(super) type Peers = HashMap<PeerKey, Negotiated>;

fn peer_header(parent: &mut Node, peer: Peer, frame: &[u8]) -> Result<()> {
    let name = ["Global", "L3VPN", "Local", "Local RIB"]
        .get(usize::from(peer.peer_type))
        .unwrap_or(&"Unknown");
    let rd = bgp_wire::distinguisher(&mut peer.distinguisher.as_slice())?.0;
    let header = parent.add(
        "Per-Peer Header",
        wire::HEADER_LEN,
        wire::PEER_HEADER_LEN,
        format!("{name} {} AS{} RD={rd}", peer.address, peer.asn),
    )?;
    header.field(
        "Peer Type",
        field::TYPE,
        format!("{} ({name})", peer.peer_type),
    )?;
    header.field(
        "Peer Flags",
        field::FLAGS,
        format!("0x{:02x}", peer.raw_flags),
    )?;
    header.field("Peer Distinguisher", field::DISTINGUISHER, rd)?;
    let address = if peer.peer_type != peer_type::LOC_RIB && peer.address.is_ipv4() {
        let padding = field::ADDRESS.start..field::IPV4.start;
        header.raw(
            "IPv4 Address Padding",
            padding.start,
            &frame[wire::HEADER_LEN..][padding],
        )?;
        field::IPV4
    } else {
        field::ADDRESS
    };
    header.field("Peer Address", address, peer.address.to_string())?;
    header.field("Peer AS", field::ASN, peer.asn)?;
    header.field(
        "Peer BGP ID",
        field::BGP_ID,
        peer.bgp_identifier.to_string(),
    )?;
    header.field("Timestamp Seconds", field::SECONDS, peer.timestamp_seconds)?;
    header.field(
        "Timestamp Microseconds",
        field::MICROSECONDS,
        peer.timestamp_microseconds,
    )?;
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
    let kind = frame[wire::TYPE_OFFSET];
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
    let common = node.add("Common Header", 0, wire::HEADER_LEN, "")?;
    common.add("Version", 0, 1, version)?;
    common.add("Length", 1, size_of::<u32>(), frame.len())?;
    common.add(
        "Message Type",
        wire::TYPE_OFFSET,
        1,
        format!("{kind} ({name})"),
    )?;
    let mut ctx = Context::default();
    let key = message
        .peer
        .map(|p| (p.peer_type, p.distinguisher, p.address, p.asn));
    if let (Some(peer), Some(id)) = (message.peer, key) {
        peer_header(node, peer, frame)?;
        if let Some(negotiated) = peers.get(&id) {
            ctx = if peer.flags & peer_flags::ADJ_RIB_OUT != 0 {
                &negotiated.send
            } else {
                &negotiated.receive
            }
            .clone();
        }
        if peer.peer_type != peer_type::LOC_RIB && peer.flags & peer_flags::TWO_OCTET_ASN != 0 {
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
            node.field(
                "Local Address",
                up::LOCAL_ADDRESS,
                local_address.to_string(),
            )?;
            node.field("Local Port", up::LOCAL_PORT, local_port)?;
            node.field("Remote Port", up::REMOTE_PORT, remote_port)?;
            let mut pos = up::REMOTE_PORT.end;
            for label in ["Sent BGP OPEN", "Received BGP OPEN"] {
                if !frame[pos..].starts_with(&bgp_wire::MARKER) {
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
            node.add("Reason", PEER_BODY_OFFSET, 1, format!("{reason} ({text})"))?;
            let mut pos = PEER_BODY_OFFSET + 1;
            if matches!(
                reason,
                peer_down::LOCAL_NOTIFICATION | peer_down::REMOTE_NOTIFICATION
            ) {
                let size = bgp_wire::frame_length(&data)?;
                embedded(node, pos, "BGP Notification", &data[..size], &ctx, false)?;
                pos += size;
            } else if reason == peer_down::LOCAL_FSM {
                node.add(
                    "FSM Event Code",
                    pos,
                    wire::FSM_EVENT_LEN,
                    u16::from_be_bytes([data[0], data[1]]),
                )?;
                pos += wire::FSM_EVENT_LEN;
            }
            records(node, pos, kind, &message.tlvs, &mut ctx, &[])?;
        }
        Body::Initiation(tlvs) | Body::Termination(tlvs) => {
            peers.clear();
            records(node, wire::HEADER_LEN, kind, &tlvs, &mut ctx, &[])?;
        }
        Body::RouteMonitoring { messages, tlvs } => {
            if version == wire::V3 {
                let mut pos = PEER_BODY_OFFSET;
                for packet in messages {
                    embedded(node, pos, "BGP Message", &packet, &ctx, false)?;
                    pos += packet.len();
                }
            } else {
                records(node, PEER_BODY_OFFSET, kind, &tlvs, &mut ctx, &[])?;
            }
        }
        Body::RouteMirroring(tlvs) => records(node, PEER_BODY_OFFSET, kind, &tlvs, &mut ctx, &[])?,
        Body::Statistics(stats) if message.tlvs.is_empty() => statistics(
            node,
            PEER_BODY_OFFSET,
            node.length - PEER_BODY_OFFSET,
            &stats,
        )?,
        Body::Statistics(stats) => records(
            node,
            PEER_BODY_OFFSET,
            kind,
            &message.tlvs,
            &mut ctx,
            &stats,
        )?,
        Body::Unknown { data, .. } => node.raw("Payload", wire::HEADER_LEN, &data)?,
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

fn records(
    parent: &mut Node,
    start: usize,
    kind: u8,
    tlvs: &[Tlv],
    ctx: &mut Context,
    stats: &[Tlv],
) -> Result<()> {
    let list = parent.add("TLVs", start, parent.length - start, "")?;
    let legacy = matches!(kind, message::ROUTE_MONITORING | message::ROUTE_MIRRORING)
        && !tlvs.iter().any(|t| t.kind == tlv_type::BGP_MESSAGE)
        && tlvs.iter().any(|t| {
            t.kind == tlv_type::LEGACY_BGP_MESSAGE && t.value.starts_with(&bgp_wire::MARKER)
        });
    let indexed = tlvs.iter().any(|t| t.index.is_some());
    let marked = wire::marked_add_path(
        tlvs,
        if legacy {
            tlv_type::LEGACY_PATH_MARKING
        } else {
            tlv_type::PATH_MARKING
        },
    );
    if matches!(kind, message::ROUTE_MONITORING | message::ROUTE_MIRRORING) {
        for tlv in tlvs.iter().filter(|t| {
            t.enterprise.is_none()
                && t.kind
                    == if legacy {
                        tlv_type::LEGACY_STATELESS_PARSING
                    } else {
                        tlv_type::STATELESS_PARSING
                    }
        }) {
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
        let len = value.len() + usize::from(t.enterprise.is_some()) * wire::ENTERPRISE_NUMBER_LEN;
        let header = TLV_HEADER_LEN + usize::from(t.index.is_some()) * wire::TLV_INDEX_LEN;
        let size = header + len;
        let name = if t.enterprise.is_some() {
            "Enterprise"
        } else {
            wire::tlv_name(kind, t.kind, indexed, legacy)
        };
        let item = list.add(format!("TLV {}: {name}", i + 1), pos, size, "")?;
        let raw = t.kind
            | if t.enterprise.is_some() {
                wire::ENTERPRISE_FLAG
            } else {
                0
            };
        item.add("Raw Type", 0, wire::TLV_TYPE_LEN, format!("0x{raw:04x}"))?;
        item.add(
            "Type",
            0,
            wire::TLV_TYPE_LEN,
            format!("{} ({name})", t.kind),
        )?;
        item.add("Length", wire::TLV_TYPE_LEN, wire::TLV_LENGTH_WIDTH, len)?;
        if let Some(index) = t.index {
            item.add(
                "Index",
                TLV_HEADER_LEN,
                wire::TLV_INDEX_LEN,
                format!("{index}{}", if t.group { " (group)" } else { "" }),
            )?;
        }
        if let Some(enterprise) = t.enterprise {
            item.add(
                "Enterprise Number",
                header,
                wire::ENTERPRISE_NUMBER_LEN,
                enterprise,
            )?;
        }
        let off = size - value.len();
        match name {
            "BGP Message" => embedded(item, off, name, value, ctx, marked)?,
            "Stateless Parsing" => {
                let caps = item.add("Capabilities", off, value.len(), "")?;
                bgp::capabilities(caps, value)?;
            }
            "Path Marking" if value.len() >= PATH_STATUS_LEN => {
                item.add(
                    "Path Status",
                    off,
                    PATH_STATUS_LEN,
                    format!("0x{}", hex::encode(&value[..PATH_STATUS_LEN])),
                )?;
                if let Some(reason) = value[PATH_STATUS_LEN..].first_chunk::<PATH_REASON_LEN>() {
                    item.add(
                        "Path Status Reason",
                        off + PATH_STATUS_LEN,
                        PATH_REASON_LEN,
                        u16::from_be_bytes(*reason),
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
    group.add("Count", 0, size_of::<u32>(), stats.len())?;
    let mut pos = size_of::<u32>();
    for (i, stat) in stats.iter().enumerate() {
        let size = TLV_HEADER_LEN + stat.value.len();
        let item = group.add(format!("Statistic {}", i + 1), pos, size, "")?;
        item.add("Type", 0, wire::TLV_TYPE_LEN, stat.kind)?;
        item.add(
            "Length",
            wire::TLV_TYPE_LEN,
            wire::TLV_LENGTH_WIDTH,
            stat.value.len(),
        )?;
        item.raw("Value", TLV_HEADER_LEN, &stat.value)?;
        pos += size;
    }
    Ok(())
}
