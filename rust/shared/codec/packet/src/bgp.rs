use crate::{attributes, Node};
use anyhow::Result;
use netnexus_bgp_codec::{
    self as wire, afi, capability, mpls, mvpn, open_field as open_offset, safi,
    unreachability as report, AddressFamily, Context, Message, NlriDetail, Open, UpdateSections,
    AFI_LEN, AFI_SAFI_LEN, CAPABILITY_HEADER_LEN, HEADER_LEN, IPV4_LEN, IPV6_LEN, RD_LEN,
    SECTION_LENGTH_WIDTH, SR_POLICY_ENDPOINT,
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
    let kind = frame[wire::TYPE_OFFSET];
    let name = [
        "",
        "OPEN",
        "UPDATE",
        "NOTIFICATION",
        "KEEPALIVE",
        "ROUTE_REFRESH",
    ][usize::from(kind)];
    let node = tree.add("BGP Packet", start, frame.len(), "")?;
    node.add("Marker", 0, wire::MARKER.len(), "All ones (0xFF)")?;
    node.add("Length", wire::MARKER.len(), size_of::<u16>(), frame.len())?;
    node.add("Type", wire::TYPE_OFFSET, 1, format!("{kind} ({name})"))?;
    if kind == wire::message::UPDATE {
        // Normalized routes intentionally discard on-wire ordering, original
        // AS4 segments and empty attributes. Keep the borrowed wire sections.
        let sections = UpdateSections::read(&frame[HEADER_LEN..])?;
        node.add(
            "Withdrawn Routes Length",
            HEADER_LEN,
            SECTION_LENGTH_WIDTH,
            sections.withdrawn.len(),
        )?;
        routes(
            node,
            HEADER_LEN + SECTION_LENGTH_WIDTH,
            sections.withdrawn,
            AddressFamily::IPV4_UNICAST,
            ctx,
            marked,
            true,
        )?;
        let pos = HEADER_LEN + SECTION_LENGTH_WIDTH + sections.withdrawn.len();
        node.add(
            "Path Attributes Length",
            pos,
            SECTION_LENGTH_WIDTH,
            sections.attributes.len(),
        )?;
        if !sections.attributes.is_empty() {
            let group = node.add(
                "Path Attributes",
                pos + SECTION_LENGTH_WIDTH,
                sections.attributes.len(),
                "",
            )?;
            attributes::render(group, sections.attributes, ctx, marked)?;
        }
        return routes(
            node,
            pos + SECTION_LENGTH_WIDTH + sections.attributes.len(),
            sections.announced,
            AddressFamily::IPV4_UNICAST,
            ctx,
            marked,
            false,
        );
    }

    match wire::decode_message(frame, ctx)? {
        Message::Open(open) => {
            let length = frame[open_offset::PARAMETER_LENGTH];
            let extended = length != 0
                && frame.get(open_offset::PARAMETERS) == Some(&wire::EXTENDED_PARAMETERS);
            node.add(
                "Version",
                open_offset::VERSION,
                1,
                frame[open_offset::VERSION],
            )?;
            node.field(
                "ASN",
                open_offset::ASN,
                u16::from_be_bytes(frame[open_offset::ASN].try_into()?),
            )?;
            node.field("Hold Time", open_offset::HOLD_TIME, open.hold_time)?;
            node.field(
                "BGP Identifier (Router ID)",
                open_offset::ROUTER_ID,
                open.router_id.to_string(),
            )?;
            node.add(
                "Optional Parameters Length",
                open_offset::PARAMETER_LENGTH,
                1,
                length,
            )?;
            let pos = if extended {
                node.add(
                    "Extended Length Marker",
                    open_offset::PARAMETERS,
                    1,
                    wire::EXTENDED_PARAMETERS,
                )?;
                node.field(
                    "Extended Length",
                    open_offset::EXTENDED_LENGTH,
                    frame.len() - open_offset::EXTENDED_LENGTH.end,
                )?;
                open_offset::EXTENDED_LENGTH.end
            } else {
                open_offset::PARAMETERS
            };
            let mut params = &frame[pos..];
            if !params.is_empty() {
                let group = node.add("Optional Parameters", pos, params.len(), "")?;
                while !params.is_empty() {
                    let start = group.length - params.len();
                    let (kind, body) = wire::read_parameter(&mut params, extended)?;
                    let head = if extended {
                        wire::EXTENDED_PARAMETER_HEADER_LEN
                    } else {
                        wire::PARAMETER_HEADER_LEN
                    };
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
                .filter_map(|(af, mode)| (mode & wire::add_path::SEND != 0).then_some(af))
                .collect();
        }
        Message::Notification {
            code,
            subcode,
            data,
        } => {
            node.add("Error Code", HEADER_LEN, 1, code)?;
            node.add(
                "Error Subcode",
                HEADER_LEN + 1,
                1,
                format!("{subcode} ({})", wire::summary::notification(code, subcode)),
            )?;
            if !data.is_empty() {
                node.raw("Data", HEADER_LEN + wire::NOTIFICATION_FIXED_LEN, &data)?;
            }
        }
        Message::RouteRefresh(family) => {
            node.add("AFI", HEADER_LEN, AFI_LEN, afi(family.afi))?;
            let reserved = HEADER_LEN + AFI_LEN;
            node.add("Reserved", reserved, 1, frame[reserved])?;
            node.add("SAFI", reserved + 1, 1, safi(family.safi))?;
        }
        Message::Keepalive => {}
        Message::Update(_) => unreachable!(),
    }
    Ok(())
}

pub(super) fn afi(code: u16) -> String {
    let name = match code {
        afi::IPV4 => "IPv4",
        afi::IPV6 => "IPv6",
        afi::L2VPN => "L2VPN",
        afi::LINK_STATE => "BGP-LS",
        afi::OPAQUE => "Opaque",
        _ => "Unknown",
    };
    format!("{code} ({name})")
}

pub(super) fn safi(code: u8) -> String {
    let name = match code {
        safi::UNICAST => "Unicast",
        safi::MULTICAST => "Multicast",
        safi::LABELED_UNICAST => "Labeled Unicast",
        safi::MVPN => "MVPN",
        safi::ENCAP => "Encap",
        safi::VPLS => "VPLS",
        safi::MDT => "MDT",
        safi::EVPN => "EVPN",
        safi::LINK_STATE => "BGP-LS",
        safi::LINK_STATE_VPN => "BGP-LS-VPN",
        safi::SR_POLICY => "SR Policy",
        safi::UNREACHABILITY => "Unreachability",
        safi::VPN_UNICAST => "MPLS VPN",
        safi::VPN_MULTICAST => "Multicast VPN",
        safi::RTC => "Route Target Constraints",
        safi::FLOWSPEC => "FlowSpec",
        safi::VPN_FLOWSPEC => "VPN FlowSpec",
        safi::QP => "QP",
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
            capability::MULTIPROTOCOL => "Multiprotocol Extensions",
            capability::ROUTE_REFRESH | capability::LEGACY_ROUTE_REFRESH => "Route Refresh",
            capability::EXTENDED_NEXT_HOP => "Extended Next Hop Encoding",
            capability::ROLE => "BGP Role",
            capability::FOUR_OCTET_ASN => "4-octet AS Number",
            capability::ADD_PATH => "ADD-PATH",
            capability::ENHANCED_UNREACHABILITY => "Enhanced Unreachability Information",
            _ => "Unknown",
        };
        let size = wire::CAPABILITY_HEADER_LEN + value.len();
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
            capability::MULTIPROTOCOL => {
                let f = open.families[0];
                cap.add("AFI", CAPABILITY_HEADER_LEN, AFI_LEN, afi(f.afi))?;
                cap.add(
                    "Reserved",
                    CAPABILITY_HEADER_LEN + AFI_LEN,
                    1,
                    value[AFI_LEN],
                )?;
                cap.add("SAFI", CAPABILITY_HEADER_LEN + AFI_LEN + 1, 1, safi(f.safi))?;
            }
            capability::EXTENDED_NEXT_HOP => {
                for (i, (f, hop)) in open.extended_next_hop.iter().enumerate() {
                    let tuple = cap.add(
                        format!("Next Hop Tuple {}", i + 1),
                        CAPABILITY_HEADER_LEN + i * capability::NEXT_HOP_TUPLE_LEN,
                        capability::NEXT_HOP_TUPLE_LEN,
                        format!("{} / {}", f.name(), afi(*hop)),
                    )?;
                    tuple.add("NLRI AFI", 0, AFI_LEN, afi(f.afi))?;
                    tuple.add("NLRI SAFI", AFI_LEN, size_of::<u16>(), safi(f.safi))?;
                    tuple.add(
                        "Next Hop AFI",
                        capability::NEXT_HOP_TUPLE_LEN - AFI_LEN,
                        AFI_LEN,
                        afi(*hop),
                    )?;
                }
            }
            capability::ROLE => {
                if let Some(role) = open.role {
                    let role_name = wire::summary::role_name(role);
                    cap.add(
                        "Role",
                        CAPABILITY_HEADER_LEN,
                        1,
                        format!("{role} ({role_name})"),
                    )?;
                }
            }
            capability::FOUR_OCTET_ASN => {
                cap.add(
                    "4-Octet AS Number",
                    CAPABILITY_HEADER_LEN,
                    size_of::<u32>(),
                    open.asn,
                )?;
            }
            capability::ADD_PATH => {
                for (i, (f, mode)) in open.add_path.iter().enumerate() {
                    let direction = wire::summary::direction(*mode);
                    let tuple = cap.add(
                        format!("ADD-PATH Tuple {}", i + 1),
                        CAPABILITY_HEADER_LEN + i * capability::ADD_PATH_TUPLE_LEN,
                        capability::ADD_PATH_TUPLE_LEN,
                        format!("{} {direction}", f.name()),
                    )?;
                    tuple.add("AFI", 0, AFI_LEN, afi(f.afi))?;
                    tuple.add("SAFI", AFI_LEN, 1, safi(f.safi))?;
                    tuple.add(
                        "Send/Receive",
                        AFI_SAFI_LEN,
                        1,
                        format!("{mode} ({direction})"),
                    )?;
                }
            }
            _ => {
                if !value.is_empty() {
                    cap.raw("Value", CAPABILITY_HEADER_LEN, value)?;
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
    if !matches!(family.safi, safi::UNICAST | safi::MULTICAST) {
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
            node.add("Path ID", 0, size_of::<u32>(), id)?;
            pos += size_of::<u32>();
        }
        if let Some((prefix, bits)) = route.prefix {
            node.add("Prefix Length", pos, 1, bits)?;
            pos += 1;
            if matches!(
                family.safi,
                safi::LABELED_UNICAST | safi::VPN_UNICAST | safi::VPN_MULTICAST
            ) {
                if route.labels.is_empty() {
                    node.raw("Withdrawal Label", pos, &before[pos..pos + mpls::LABEL_LEN])?;
                    pos += mpls::LABEL_LEN;
                }
                for label in route.labels {
                    node.add("MPLS Label", pos, mpls::LABEL_LEN, label)?;
                    pos += mpls::LABEL_LEN;
                }
            }
            if let Some(rd) = route.rd {
                node.add(
                    "Route Distinguisher",
                    pos,
                    RD_LEN,
                    wire::distinguisher(&mut rd.as_slice())?.0,
                )?;
                pos += RD_LEN;
            }
            if bits > 0 {
                node.add(
                    "Prefix",
                    pos,
                    usize::from(bits).div_ceil(wire::OCTET_BITS),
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
                    if family.afi == afi::LINK_STATE {
                        size_of::<u16>()
                    } else {
                        1
                    },
                    kind,
                )?;
            }
            if family.afi == afi::LINK_STATE {
                crate::extensions::link_state(
                    node,
                    pos,
                    &route.raw,
                    family.safi == safi::LINK_STATE_VPN,
                )?;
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
            node.add(
                "Distinguisher",
                pos + 1,
                size_of::<u32>(),
                policy.distinguisher,
            )?;
            node.add(
                "Color",
                pos + wire::SR_POLICY_COLOR,
                size_of::<u32>(),
                policy.color,
            )?;
            node.add(
                "Endpoint",
                pos + SR_POLICY_ENDPOINT,
                raw.len() - SR_POLICY_ENDPOINT,
                policy.endpoint.to_string(),
            )?;
        }
        NlriDetail::Unreachability(info) => {
            let size = usize::from(info.mask).div_ceil(wire::OCTET_BITS);
            node.add(
                "Prefix Length",
                pos + report::PREFIX_LENGTH_OFFSET,
                1,
                info.mask,
            )?;
            node.add(
                "Prefix",
                pos + report::PREFIX_OFFSET,
                size,
                info.ip.to_string(),
            )?;
            let mut tlvs = &raw[report::PREFIX_OFFSET + size..];
            let mut reporters = info.reporters.iter().enumerate();
            while !tlvs.is_empty() {
                let start = pos + raw.len() - tlvs.len();
                let (kind, data) = wire::read_tlv(&mut tlvs)?;
                if kind != report::REPORTER || data.len() < report::REPORTER_LEN {
                    continue;
                }
                let Some((index, reporter)) = reporters.next() else {
                    break;
                };
                let record = node.add(
                    format!("Reporter {}", index + 1),
                    start,
                    report::TLV_HEADER_LEN + data.len(),
                    format!("{} AS{}", reporter.router_id, reporter.asn),
                )?;
                record.add(
                    "Router ID",
                    report::TLV_HEADER_LEN,
                    IPV4_LEN,
                    reporter.router_id.to_string(),
                )?;
                record.add(
                    "ASN",
                    report::TLV_HEADER_LEN + IPV4_LEN,
                    size_of::<u32>(),
                    reporter.asn,
                )?;
                let mut sub = &data[report::REPORTER_LEN..];
                while !sub.is_empty() {
                    let off = record.length - sub.len();
                    let (kind, value) = wire::read_tlv(&mut sub)?;
                    match (kind, value.len()) {
                        (report::REASON, report::REASON_LEN) => {
                            record.add(
                                "Reason",
                                off + report::TLV_HEADER_LEN,
                                report::REASON_LEN,
                                u16::from_be_bytes(value.try_into()?),
                            )?;
                        }
                        (report::TIMESTAMP, report::TIMESTAMP_LEN) => {
                            record.add(
                                "Timestamp",
                                off + report::TLV_HEADER_LEN,
                                report::TIMESTAMP_LEN,
                                u64::from_be_bytes(value.try_into()?).to_string(),
                            )?;
                        }
                        _ => record.raw("Value", off + report::TLV_HEADER_LEN, value)?,
                    }
                }
            }
        }
        NlriDetail::Mdt(mdt) => {
            node.add("Route Distinguisher", pos + 1, RD_LEN, mdt.rd)?;
            node.add(
                "Originating Router IP",
                pos + 1 + RD_LEN,
                IPV4_LEN,
                mdt.originating_router_ip.to_string(),
            )?;
            node.add(
                "Group IP",
                pos + 1 + RD_LEN + IPV4_LEN,
                IPV4_LEN,
                mdt.group_ip.to_string(),
            )?;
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
                const HEX_DIGITS_PER_BYTE: usize = 2;
                group.add(
                    "Leaf Route Key",
                    mvpn::HEADER_LEN,
                    key.len() / HEX_DIGITS_PER_BYTE,
                    key,
                )?;
            } else {
                group.add("Route Distinguisher", mvpn::HEADER_LEN, RD_LEN, mvpn.rd)?;
            }
            if let Some(asn) = mvpn.source_as {
                group.add(
                    "Source AS",
                    mvpn::HEADER_LEN + RD_LEN,
                    size_of::<u32>(),
                    asn,
                )?;
            }
            if let Some(ip) = mvpn.source_ip {
                group.add("Source IP", 0, raw.len(), ip)?;
            }
            if let Some(ip) = mvpn.group_ip {
                group.add("Group IP", 0, raw.len(), ip)?;
            }
            if let Some(ip) = mvpn.originating_router_ip {
                let len = if ip.is_ipv4() { IPV4_LEN } else { IPV6_LEN };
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
    node.add("AFI", 0, AFI_LEN, afi(family.afi))?;
    node.add("SAFI", AFI_LEN, 1, safi(family.safi))?;
    if !withdrawn {
        let [size] = number(&mut bytes)?;
        let hop = take(&mut bytes, usize::from(size))?;
        let (global, local) = wire::next_hop(hop)?;
        let mut text = global.map(|addr| addr.to_string()).unwrap_or_default();
        if let Some(local) = local {
            text.push_str(&format!(", {local}"));
        }
        node.add("Next Hop Length", AFI_SAFI_LEN, 1, size)?;
        node.add("Next Hop", AFI_SAFI_LEN + 1, hop.len(), text)?;
        node.add(
            "Reserved",
            AFI_SAFI_LEN + 1 + hop.len(),
            1,
            number::<1>(&mut bytes)?[0],
        )?;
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
