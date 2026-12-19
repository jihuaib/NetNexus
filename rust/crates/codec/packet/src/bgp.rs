use crate::{attributes, Node};
use anyhow::Result;
use netnexus_bgp_codec::{
    self as wire, AddressFamily, Context, Message, NlriDetail, Open, UpdateSections, HEADER_LEN,
};
use netnexus_wire::{number, take};

pub(super) fn message(
    tree: &mut Node,
    start: usize,
    frame: &[u8],
    ctx: &mut Context,
    marked: bool,
) -> Result<()> {
    // The caller has already checked the frame length and marker.
    let kind = frame[18];
    let name = [
        "",
        "OPEN",
        "UPDATE",
        "NOTIFICATION",
        "KEEPALIVE",
        "ROUTE_REFRESH",
    ][usize::from(kind)];
    let node = tree.add("BGP Packet", start, frame.len(), "")?;
    node.add("Marker", 0, 16, "All ones (0xFF)")?;
    node.add("Length", 16, 2, frame.len())?;
    node.add("Type", 18, 1, format!("{kind} ({name})"))?;
    if kind == 2 {
        // Normalized routes intentionally discard on-wire ordering, original
        // AS4 segments and empty attributes. Keep the borrowed wire sections.
        let sections = UpdateSections::read(&frame[HEADER_LEN..])?;
        node.add("Withdrawn Routes Length", 19, 2, sections.withdrawn.len())?;
        routes(
            node,
            21,
            sections.withdrawn,
            AddressFamily::IPV4_UNICAST,
            ctx,
            marked,
            true,
        )?;
        let pos = 21 + sections.withdrawn.len();
        node.add("Path Attributes Length", pos, 2, sections.attributes.len())?;
        if !sections.attributes.is_empty() {
            let group = node.add("Path Attributes", pos + 2, sections.attributes.len(), "")?;
            attributes::render(group, sections.attributes, ctx, marked)?;
        }
        return routes(
            node,
            pos + 2 + sections.attributes.len(),
            sections.announced,
            AddressFamily::IPV4_UNICAST,
            ctx,
            marked,
            false,
        );
    }

    match wire::decode_message(frame, ctx)? {
        Message::Open(open) => {
            let extended = frame[28] != 0 && frame.get(29) == Some(&255);
            node.add("Version", 19, 1, frame[19])?;
            node.add("ASN", 20, 2, u16::from_be_bytes([frame[20], frame[21]]))?;
            node.add("Hold Time", 22, 2, open.hold_time)?;
            node.add(
                "BGP Identifier (Router ID)",
                24,
                4,
                open.router_id.to_string(),
            )?;
            node.add("Optional Parameters Length", 28, 1, frame[28])?;
            if extended {
                node.add("Extended Length Marker", 29, 1, 255)?;
                node.add("Extended Length", 30, 2, frame.len() - 32)?;
            }
            let pos = if extended { 32 } else { 29 };
            let mut params = &frame[pos..];
            if !params.is_empty() {
                let group = node.add("Optional Parameters", pos, params.len(), "")?;
                while !params.is_empty() {
                    let start = group.length - params.len();
                    let (kind, body) = wire::read_parameter(&mut params, extended)?;
                    let head = if extended { 3 } else { 2 };
                    let param = group.add(
                        format!("Parameter (Type: {kind})"),
                        start,
                        head + body.len(),
                        "",
                    )?;
                    param.add("Parameter Type", 0, 1, kind)?;
                    param.add("Parameter Length", 1, head - 1, body.len())?;
                    let caps = param.add("Capabilities", head, body.len(), "")?;
                    capabilities(caps, body)?;
                }
            }
            // A standalone capture has at most one direction. Use the sender's
            // advertised direction here. BMP uses the bilateral negotiation.
            ctx.four_octet_asns = open.four_octet_asns;
            ctx.add_path = open
                .add_path
                .into_iter()
                .filter_map(|(af, mode)| (mode & 2 != 0).then_some(af))
                .collect();
        }
        Message::Notification {
            code,
            subcode,
            data,
        } => {
            node.add("Error Code", 19, 1, code)?;
            node.add(
                "Error Subcode",
                20,
                1,
                format!("{subcode} ({})", notification(code, subcode)),
            )?;
            if !data.is_empty() {
                node.raw("Data", 21, &data)?;
            }
        }
        Message::RouteRefresh(family) => {
            node.add("AFI", 19, 2, afi(family.afi))?;
            node.add("Reserved", 21, 1, frame[21])?;
            node.add("SAFI", 22, 1, safi(family.safi))?;
        }
        Message::Keepalive => {}
        Message::Update(_) => unreachable!(),
    }
    Ok(())
}

fn notification(code: u8, subcode: u8) -> &'static str {
    let names: &[&str] = match code {
        1 => &[
            "Message Header Error",
            "Connection Not Synchronized",
            "Bad Message Length",
            "Bad Message Type",
        ],
        2 => &[
            "OPEN Message Error",
            "Unsupported Version Number",
            "Bad Peer AS",
            "Bad BGP Identifier",
            "Unsupported Optional Parameter",
            "Authentication Failure",
            "Unacceptable Hold Time",
            "Unsupported Capability",
        ],
        3 => &[
            "UPDATE Message Error",
            "Malformed Attribute List",
            "Unrecognized Well-known Attribute",
            "Missing Well-known Attribute",
            "Attribute Flags Error",
            "Attribute Length Error",
            "Invalid ORIGIN Attribute",
            "AS Routing Loop",
            "Invalid NEXT_HOP Attribute",
            "Optional Attribute Error",
            "Invalid Network Field",
            "Malformed AS_PATH",
        ],
        4 => &["Hold Timer Expired"],
        5 => &[
            "Finite State Machine Error",
            "Unexpected Message in OpenSent State",
            "Unexpected Message in OpenConfirm State",
            "Unexpected Message in Established State",
        ],
        6 => &[
            "Cease",
            "Maximum Number of Prefixes Reached",
            "Administrative Shutdown",
            "Peer De-configured",
            "Administrative Reset",
            "Connection Rejected",
            "Other Configuration Change",
            "Connection Collision Resolution",
            "Out of Resources",
            "Hard Reset",
            "BFD Down",
        ],
        7 => &["ROUTE-REFRESH Message Error", "Invalid Message Length"],
        _ => &[],
    };
    names.get(usize::from(subcode)).unwrap_or(&"Unknown")
}

pub(super) fn afi(code: u16) -> String {
    let name = match code {
        1 => "IPv4",
        2 => "IPv6",
        25 => "L2VPN",
        16388 => "BGP-LS",
        16397 => "Opaque",
        _ => "Unknown",
    };
    format!("{code} ({name})")
}

pub(super) fn safi(code: u8) -> String {
    let name = match code {
        1 => "Unicast",
        2 => "Multicast",
        4 => "Labeled Unicast",
        5 => "MVPN",
        7 => "Encap",
        65 => "VPLS",
        66 => "MDT",
        70 => "EVPN",
        71 => "BGP-LS",
        72 => "BGP-LS-VPN",
        73 => "SR Policy",
        81 => "Unreachability",
        128 => "MPLS VPN",
        129 => "Multicast VPN",
        132 => "Route Target Constraints",
        133 => "FlowSpec",
        134 => "VPN FlowSpec",
        241 => "QP",
        _ => "Unknown",
    };
    format!("{code} ({name})")
}

pub(super) fn capabilities(group: &mut Node, mut bytes: &[u8]) -> Result<()> {
    while !bytes.is_empty() {
        let offset = group.length - bytes.len();
        let record = bytes;
        let (code, value) = wire::read_parameter(&mut bytes, false)?;
        let name = match code {
            1 => "Multiprotocol Extensions",
            2 | 128 => "Route Refresh",
            5 => "Extended Next Hop Encoding",
            9 => "BGP Role",
            65 => "4-octet AS Number",
            69 => "ADD-PATH",
            250 => "Enhanced Unreachability Information",
            _ => "Unknown",
        };
        let size = 2 + value.len();
        let cap = group.add(
            format!("Capability (Code: {code} - {name})"),
            offset,
            size,
            "",
        )?;
        cap.add("Code", 0, 1, code)?;
        cap.add("Length", 1, 1, value.len())?;
        let open = Open::decode_capabilities(&record[..size])?;
        match code {
            1 => {
                let f = open.families[0];
                cap.add("AFI", 2, 2, afi(f.afi))?;
                cap.add("Reserved", 4, 1, value[2])?;
                cap.add("SAFI", 5, 1, safi(f.safi))?;
            }
            5 => {
                for (i, (f, hop)) in open.extended_next_hop.iter().enumerate() {
                    let tuple = cap.add(
                        format!("Next Hop Tuple {}", i + 1),
                        2 + i * 6,
                        6,
                        format!("{} / {}", f.name(), afi(*hop)),
                    )?;
                    tuple.add("NLRI AFI", 0, 2, afi(f.afi))?;
                    tuple.add("NLRI SAFI", 2, 2, safi(f.safi))?;
                    tuple.add("Next Hop AFI", 4, 2, afi(*hop))?;
                }
            }
            9 => {
                if let Some(role) = open.role {
                    let role_name = [
                        "Provider",
                        "Route Server",
                        "Route Server Client",
                        "Customer",
                        "Peer",
                    ][usize::from(role)];
                    cap.add("Role", 2, 1, format!("{role} ({role_name})"))?;
                }
            }
            65 => {
                cap.add("4-Octet AS Number", 2, 4, open.asn)?;
            }
            69 => {
                for (i, (f, mode)) in open.add_path.iter().enumerate() {
                    let direction =
                        ["", "Receive Only", "Send Only", "Send/Receive"][usize::from(*mode)];
                    let tuple = cap.add(
                        format!("ADD-PATH Tuple {}", i + 1),
                        2 + i * 4,
                        4,
                        format!("{} {direction}", f.name()),
                    )?;
                    tuple.add("AFI", 0, 2, afi(f.afi))?;
                    tuple.add("SAFI", 2, 1, safi(f.safi))?;
                    tuple.add("Send/Receive", 3, 1, format!("{mode} ({direction})"))?;
                }
            }
            _ => {
                if !value.is_empty() {
                    cap.raw("Value", 2, value)?;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn routes(
    parent: &mut Node,
    start: usize,
    mut bytes: &[u8],
    family: AddressFamily,
    ctx: &Context,
    marked: bool,
    withdrawn: bool,
) -> Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    let mut name = if withdrawn {
        "Withdrawn Routes"
    } else {
        "NLRI"
    }
    .to_owned();
    if !matches!(family.safi, 1 | 2) {
        name.push_str(" Data");
    }
    let list = parent.add(name, start, bytes.len(), "")?;
    let override_ctx;
    let ctx = if marked {
        override_ctx = Context {
            four_octet_asns: ctx.four_octet_asns,
            add_path: vec![family],
        };
        &override_ctx
    } else {
        ctx
    };
    while !bytes.is_empty() {
        let start = list.length - bytes.len();
        let before = bytes;
        let route = match wire::decode_nlri(&mut bytes, family, ctx) {
            Ok(route) => route,
            Err(err) => {
                list.add("Malformed Route", start, before.len(), err.to_string())?;
                break;
            }
        };
        let size = before.len() - bytes.len();
        let node = list.add(
            format!("Route {}", list.children.len() + 1),
            start,
            size,
            route.display_prefix(),
        )?;
        let mut pos = 0;
        if let Some(id) = route.path_id {
            node.add("Path ID", 0, 4, id)?;
            pos += 4;
        }
        if let Some((prefix, bits)) = route.prefix {
            node.add("Prefix Length", pos, 1, bits)?;
            pos += 1;
            if matches!(family.safi, 4 | 128 | 129) {
                if route.labels.is_empty() {
                    node.raw("Withdrawal Label", pos, &before[pos..pos + 3])?;
                    pos += 3;
                }
                for label in route.labels {
                    node.add("MPLS Label", pos, 3, label)?;
                    pos += 3;
                }
            }
            if let Some(rd) = route.rd {
                node.add(
                    "Route Distinguisher",
                    pos,
                    8,
                    wire::distinguisher(&mut rd.as_slice())?.0,
                )?;
                pos += 8;
            }
            if bits > 0 {
                node.add(
                    "Prefix",
                    pos,
                    usize::from(bits).div_ceil(8),
                    prefix.to_string(),
                )?;
            }
            node.value = format!("{bits} bits: {prefix}").into();
        } else {
            node.raw("Raw NLRI", pos, &route.raw)?;
            if let Some(kind) = route.route_type() {
                node.add(
                    "Route Type",
                    pos,
                    if family.afi == 16388 { 2 } else { 1 },
                    kind,
                )?;
            }
            if family.afi == 16388 {
                crate::extensions::link_state(node, pos, &route.raw, family.safi == 72)?;
            }
            if let Some(detail) = route.detail() {
                details(node, pos, &route.raw, detail)?;
            }
        }
    }
    Ok(())
}

fn details(node: &mut Node, pos: usize, raw: &[u8], detail: NlriDetail) -> Result<()> {
    match detail {
        NlriDetail::SrPolicy(policy) => {
            node.add("Distinguisher", pos + 1, 4, policy.distinguisher)?;
            node.add("Color", pos + 5, 4, policy.color)?;
            node.add(
                "Endpoint",
                pos + 9,
                raw.len() - 9,
                policy.endpoint.to_string(),
            )?;
        }
        NlriDetail::Unreachability(info) => {
            let size = usize::from(info.mask).div_ceil(8);
            node.add("Prefix Length", pos + 2, 1, info.mask)?;
            node.add("Prefix", pos + 3, size, info.ip.to_string())?;
            let mut tlvs = &raw[3 + size..];
            let mut reporters = info.reporters.iter().enumerate();
            while !tlvs.is_empty() {
                let start = pos + raw.len() - tlvs.len();
                let (kind, data) = wire::read_tlv(&mut tlvs)?;
                if kind != 1 || data.len() < 8 {
                    continue;
                }
                let Some((index, reporter)) = reporters.next() else {
                    break;
                };
                let record = node.add(
                    format!("Reporter {}", index + 1),
                    start,
                    3 + data.len(),
                    format!("{} AS{}", reporter.router_id, reporter.asn),
                )?;
                record.add("Router ID", 3, 4, reporter.router_id.to_string())?;
                record.add("ASN", 7, 4, reporter.asn)?;
                let mut sub = &data[8..];
                while !sub.is_empty() {
                    let off = record.length - sub.len();
                    let (kind, value) = wire::read_tlv(&mut sub)?;
                    match (kind, value.len()) {
                        (1, 2) => {
                            record.add(
                                "Reason",
                                off + 3,
                                2,
                                u16::from_be_bytes(value.try_into()?),
                            )?;
                        }
                        (2, 8) => {
                            record.add(
                                "Timestamp",
                                off + 3,
                                8,
                                u64::from_be_bytes(value.try_into()?).to_string(),
                            )?;
                        }
                        _ => record.raw("Value", off + 3, value)?,
                    }
                }
            }
        }
        NlriDetail::Mdt(mdt) => {
            node.add("Route Distinguisher", pos + 1, 8, mdt.rd)?;
            node.add(
                "Originating Router IP",
                pos + 9,
                4,
                mdt.originating_router_ip.to_string(),
            )?;
            node.add("Group IP", pos + 13, 4, mdt.group_ip.to_string())?;
        }
        NlriDetail::Qp(qp) => {
            node.add("Prefix", pos, raw.len(), format!("{}/{}", qp.ip, qp.mask))?;
            if let (Some(dqpn), Some(bits)) = (qp.dqpn, qp.dqpn_bits) {
                node.add("DQPN", pos, raw.len(), dqpn)?;
                node.add("DQPN Bits", pos, raw.len(), bits)?;
            }
        }
        NlriDetail::Mvpn(mvpn) => {
            let group = node.add("Route Attributes", pos, raw.len(), "")?;
            if let Some(key) = mvpn.leaf_route_key {
                group.add("Leaf Route Key", 2, key.len() / 2, key)?;
            } else {
                group.add("Route Distinguisher", 2, 8, mvpn.rd)?;
            }
            if let Some(asn) = mvpn.source_as {
                group.add("Source AS", 10, 4, asn)?;
            }
            if let Some(ip) = mvpn.source_ip {
                group.add("Source IP", 0, raw.len(), ip)?;
            }
            if let Some(ip) = mvpn.group_ip {
                group.add("Group IP", 0, raw.len(), ip)?;
            }
            if let Some(ip) = mvpn.originating_router_ip {
                let len = if ip.is_ipv4() { 4 } else { 16 };
                group.add(
                    "Originating Router IP",
                    raw.len() - len,
                    len,
                    ip.to_string(),
                )?;
            }
        }
    }
    Ok(())
}

pub(super) fn multiprotocol(
    node: &mut Node,
    mut bytes: &[u8],
    ctx: &Context,
    marked: bool,
    withdrawn: bool,
) -> Result<()> {
    let family = AddressFamily::read(&mut bytes)?;
    node.add("AFI", 0, 2, afi(family.afi))?;
    node.add("SAFI", 2, 1, safi(family.safi))?;
    if !withdrawn {
        let [size] = number(&mut bytes)?;
        let hop = take(&mut bytes, usize::from(size))?;
        let (global, local) = wire::next_hop(hop)?;
        let mut text = global.map(|addr| addr.to_string()).unwrap_or_default();
        if let Some(local) = local {
            text.push_str(&format!(", {local}"));
        }
        node.add("Next Hop Length", 3, 1, size)?;
        node.add("Next Hop", 4, hop.len(), text)?;
        node.add("Reserved", 4 + hop.len(), 1, number::<1>(&mut bytes)?[0])?;
    }
    routes(
        node,
        node.length - bytes.len(),
        bytes,
        family,
        ctx,
        marked,
        withdrawn,
    )
}
