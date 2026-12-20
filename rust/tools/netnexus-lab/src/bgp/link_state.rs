//! Attribute text in the peer diagnostic stream. The shared codec supplies
//! bounded TLVs and the BGP-LS registry, including nested SID structures.
use super::{bgp, extensions};
use anyhow::{bail, ensure, Result};
use bgp::{link_field as field, link_msd as msd, link_tlv as ls};
use std::net::{Ipv4Addr, Ipv6Addr};

fn label(kind: usize) -> String {
    match kind {
        ls::MULTI_TOPOLOGY => "Multi-Topology ID",
        ls::NODE_MSD => "Node MSD",
        ls::LINK_MSD => "Link MSD",
        ls::NODE_FLAGS => "Node Flag Bits",
        ls::OPAQUE_NODE => "Opaque Node Attribute",
        ls::NODE_NAME => "Node Name",
        ls::ISIS_AREA_ID => "IS-IS Area Identifier",
        ls::IPV4_ROUTER_ID => "IPv4 Router-ID of Local Node",
        ls::IPV6_ROUTER_ID => "IPv6 Router-ID of Local Node",
        ls::REMOTE_IPV4_ROUTER_ID => "IPv4 Router-ID of Remote Node",
        ls::REMOTE_IPV6_ROUTER_ID => "IPv6 Router-ID of Remote Node",
        ls::SRV6_CAPABILITIES => "SRv6 Capabilities",
        ls::ADMIN_GROUP => "Administrative Group",
        ls::MAX_LINK_BANDWIDTH => "Maximum Link Bandwidth",
        ls::MAX_RESERVABLE_BANDWIDTH => "Maximum Reservable Link Bandwidth",
        ls::UNRESERVED_BANDWIDTH => "Unreserved Bandwidth",
        ls::TE_METRIC => "TE Default Metric",
        ls::LINK_PROTECTION => "Link Protection Type",
        ls::MPLS_PROTOCOL_MASK => "MPLS Protocol Mask",
        ls::IGP_METRIC => "IGP Metric",
        ls::SHARED_RISK_LINK_GROUP => "Shared Risk Link Group",
        ls::OPAQUE_LINK => "Opaque Link Attribute",
        ls::LINK_NAME => "Link Name",
        ls::SRV6_END_X => "SRv6 End.X SID",
        ls::ISIS_LAN_END_X => "IS-IS SRv6 LAN End.X SID",
        ls::OSPF_LAN_END_X => "OSPFv3 SRv6 LAN End.X SID",
        ls::IGP_FLAGS => "IGP Flags",
        ls::IGP_ROUTE_TAG => "IGP Route Tag",
        ls::IGP_EXTENDED_ROUTE_TAG => "IGP Extended Route Tag",
        ls::PREFIX_METRIC => "Prefix Metric",
        ls::OSPF_FORWARDING_ADDRESS => "OSPF Forwarding Address",
        ls::OPAQUE_PREFIX => "Opaque Prefix Attribute",
        ls::SRV6_LOCATOR => "SRv6 Locator",
        ls::ENDPOINT_BEHAVIOR => "SRv6 Endpoint Behavior",
        ls::PEER_NODE_SID => "SRv6 BGP PeerNode SID",
        ls::SID_STRUCTURE => "SRv6 SID Structure",
        ls::SR_CANDIDATE_STATE => "SR Candidate Path State",
        ls::SR_CANDIDATE_NAME => "SR Candidate Path Name",
        ls::SR_SEGMENT_LIST => "SR Segment List",
        ls::SRV6_BINDING_SID => "SRv6 Binding SID",
        ls::SR_POLICY_NAME => "SR Policy Name",

        _ => return format!("Unknown ({kind})"),
    }
    .into()
}

fn msd_name(kind: u8) -> String {
    match kind {
        msd::BASE_MPLS_IMPOSITION => "Base MPLS Imposition",
        msd::SRH_MAX_SEGMENTS_LEFT => "SRH Max Segments Left",
        msd::SRH_MAX_END_POP => "SRH Max End Pop",
        msd::SRH_MAX_H_ENCAPS => "SRH Max H.Encaps",
        msd::SRH_MAX_END_D => "SRH Max End D",

        _ => return format!("MSD {kind}"),
    }
    .into()
}

fn address(bytes: &[u8]) -> Result<String> {
    Ok(match bytes.len() {
        bgp::IPV4_LEN => Ipv4Addr::from(<[u8; bgp::IPV4_LEN]>::try_from(bytes)?).to_string(),
        bgp::IPV6_LEN => Ipv6Addr::from(<[u8; bgp::IPV6_LEN]>::try_from(bytes)?).to_string(),
        _ => format!("0x{}", hex::encode(bytes)),
    })
}

fn collect<const N: usize>(bytes: &[u8], show: impl Fn([u8; N]) -> String) -> String {
    let (items, rest) = bytes.as_chunks::<N>();
    if !rest.is_empty() || items.is_empty() {
        return format!("0x{}", hex::encode(bytes));
    }
    items
        .iter()
        .copied()
        .map(show)
        .collect::<Vec<_>>()
        .join(", ")
}

fn segment_list(value: &[u8]) -> Result<String> {
    let Some((header, mut tail)) = value.split_first_chunk::<{ field::SR_LIST_HEADER }>() else {
        bail!("SR Segment List length is invalid")
    };
    let weight = u32::from_be_bytes(header[field::SR_LIST_WEIGHT..].try_into()?);
    let mut values = Vec::new();
    while !tail.is_empty() {
        ensure!(
            tail.len() >= ls::HEADER_LEN,
            "SR Segment List sub-TLV header is truncated"
        );
        let (kind, v) = bgp::ls_tlv(&mut tail)
            .map_err(|_| anyhow::anyhow!("SR Segment List sub-TLV exceeds parent length"))?;
        if kind != ls::SR_SEGMENT {
            continue;
        }
        let Some((info, sid)) = v.split_first_chunk::<{ field::SEGMENT_HEADER }>() else {
            bail!("SR Segment header is truncated")
        };
        let value = match info[0] {
            field::MPLS_SEGMENT if sid.len() > size_of::<u32>() => {
                (u32::from_be_bytes(*sid.first_chunk().unwrap()) >> field::MPLS_SHIFT).to_string()
            }
            field::SRV6_SEGMENT if sid.len() > bgp::IPV6_LEN => address(&sid[..bgp::IPV6_LEN])?,
            field::MPLS_SEGMENT | field::SRV6_SEGMENT => {
                bail!("SR Segment SID or algorithm is truncated")
            }
            other => format!("Type {other}"),
        };
        values.push(value);
    }
    Ok(format!("Weight {weight} · {}", values.join(" → ")))
}

fn sid(value: &[u8]) -> Result<String> {
    let [block, node, function, arg] = value else {
        bail!("Invalid SRv6 SID Structure TLV length {}", value.len());
    };
    Ok(format!("LB={block}, LN={node}, Fun={function}, Arg={arg}"))
}

fn descriptor(kind: usize, value: &[u8]) -> Result<String> {
    let invalid = || anyhow::anyhow!("Invalid {} TLV length {}", label(kind), value.len());
    let mut rest = match kind {
        ls::SRV6_LOCATOR => field::SRV6_LOCATOR_HEADER,
        ls::SRV6_END_X => field::SRV6_END_X_BASE + bgp::IPV6_LEN,
        ls::ISIS_LAN_END_X => field::SRV6_END_X_BASE + field::ISIS_SYSTEM_ID + bgp::IPV6_LEN,
        ls::OSPF_LAN_END_X => field::SRV6_END_X_BASE + bgp::IPV4_LEN + bgp::IPV6_LEN,
        _ => bail!("unknown descriptor"),
    };
    let (main, mut tail) = value.split_at_checked(rest).ok_or_else(invalid)?;
    let mut fields = Vec::new();
    if kind == ls::SRV6_LOCATOR {
        let [flags, algorithm, _, _, a, b, c, d] = main else {
            return Err(invalid());
        };
        fields.push(format!(
            "Flags=0x{flags:02x}, Algorithm={algorithm}, Metric={}",
            u32::from_be_bytes([*a, *b, *c, *d])
        ));
    } else {
        let [a, b, flags, algorithm, weight, _, ..] = main else {
            return Err(invalid());
        };
        let code = u16::from_be_bytes([*a, *b]);
        fields.push(format!(
            "{} ({code}), Flags=0x{flags:02x}, Algorithm={algorithm}",
            extensions::behavior(code)
        ));
        rest -= bgp::IPV6_LEN;
        let neighbor = &main[field::SRV6_END_X_BASE..rest];
        if kind == ls::ISIS_LAN_END_X {
            let system = neighbor
                .as_chunks::<2>()
                .0
                .iter()
                .map(hex::encode)
                .collect::<Vec<_>>()
                .join(".");
            fields.push(format!("Neighbor={system}"));
        } else if kind == ls::OSPF_LAN_END_X {
            fields.push(format!("Neighbor={}", address(neighbor)?));
        }
        fields.push(format!("Weight={weight}, SID={}", address(&main[rest..])?));
    }
    while !tail.is_empty() {
        let (sub, bytes) = next(&mut tail).map_err(|e| anyhow::anyhow!("{}: {e}", label(kind)))?;
        fields.push(if kind != ls::SRV6_LOCATOR && sub == ls::SID_STRUCTURE {
            format!(
                "{} [{}]",
                label(sub),
                sid(bytes).map_err(|e| anyhow::anyhow!("{}: {e}", label(kind)))?
            )
        } else {
            format!("Unknown ({sub}) [0x{}]", hex::encode(bytes))
        });
    }
    Ok(fields.join(", "))
}

fn display(kind: usize, bytes: &[u8]) -> Result<String> {
    use ls::*;
    Ok(match (kind, bytes) {
        (NODE_NAME | LINK_NAME | SR_CANDIDATE_NAME | SR_POLICY_NAME, _) => {
            String::from_utf8_lossy(bytes).into_owned()
        }
        (
            IPV4_ROUTER_ID
            | IPV6_ROUTER_ID
            | REMOTE_IPV4_ROUTER_ID
            | REMOTE_IPV6_ROUTER_ID
            | OSPF_FORWARDING_ADDRESS,
            _,
        ) => address(bytes)?,
        (TE_METRIC | PREFIX_METRIC, [a, b, c, d]) => {
            u32::from_be_bytes([*a, *b, *c, *d]).to_string()
        }
        (IGP_METRIC, [v]) => (v & field::ISIS_METRIC_MASK).to_string(),
        (IGP_METRIC, [a, b]) => u16::from_be_bytes([*a, *b]).to_string(),
        (IGP_METRIC, [a, b, c]) => u32::from_be_bytes([0, *a, *b, *c]).to_string(),
        (MAX_LINK_BANDWIDTH | MAX_RESERVABLE_BANDWIDTH | UNRESERVED_BANDWIDTH, _)
            if bytes.len().is_multiple_of(size_of::<f32>()) =>
        {
            format!(
                "{} B/s",
                collect(bytes, |v| f32::from_be_bytes(v).to_string())
            )
        }
        (MULTI_TOPOLOGY, _) => collect(bytes, |v| {
            (usize::from(u16::from_be_bytes(v)) & MULTI_TOPOLOGY_MASK).to_string()
        }),
        (SHARED_RISK_LINK_GROUP | IGP_ROUTE_TAG, _) => {
            collect(bytes, |v| u32::from_be_bytes(v).to_string())
        }
        (IGP_EXTENDED_ROUTE_TAG, _) => collect(bytes, |v| u64::from_be_bytes(v).to_string()),
        (NODE_MSD | LINK_MSD, _)
            if !bytes.is_empty() && bytes.len().is_multiple_of(MSD_PAIR_LEN) =>
        {
            collect(bytes, |[k, v]| format!("{}={v}", msd_name(k)))
        }
        (SID_STRUCTURE, _) => sid(bytes)?,
        (SRV6_CAPABILITIES, [a, b, _, _]) => {
            let flags = u16::from_be_bytes([*a, *b]);
            format!(
                "Flags=0x{flags:04x}, O={}",
                u8::from(flags & field::SRV6_O_FLAG != 0)
            )
        }
        (ENDPOINT_BEHAVIOR, [a, b, flags, algorithm]) => {
            let code = u16::from_be_bytes([*a, *b]);
            format!(
                "{} ({code}), Flags=0x{flags:02x}, Algorithm={algorithm}",
                extensions::behavior(code)
            )
        }
        (PEER_NODE_SID, [flags, weight, _, _, a, b, c, d, ip @ ..])
            if bytes.len() == field::PEER_NODE_SID_LEN =>
        {
            format!(
                "Peer AS={}, BGP ID={}, Flags=0x{flags:02x}, Weight={weight}",
                u32::from_be_bytes([*a, *b, *c, *d]),
                address(ip)?
            )
        }
        (SRV6_END_X | ISIS_LAN_END_X | OSPF_LAN_END_X | SRV6_LOCATOR, _) => {
            descriptor(kind, bytes)?
        }
        (NODE_MSD | LINK_MSD | SRV6_CAPABILITIES | ENDPOINT_BEHAVIOR | PEER_NODE_SID, _) => {
            bail!("Invalid {} TLV length {}", label(kind), bytes.len())
        }
        (SR_CANDIDATE_STATE, [priority, _, a, b, c, d, e, f]) => format!(
            "Preference {} · Priority {priority} · Flags 0x{:x}",
            u32::from_be_bytes([*c, *d, *e, *f]),
            u16::from_be_bytes([*a, *b])
        ),
        (SR_SEGMENT_LIST, _) => segment_list(bytes)?,
        (SRV6_BINDING_SID, _) if bytes.len() >= field::BINDING_SID_OFFSET + bgp::IPV6_PAIR_LEN => {
            let pair = &bytes[field::BINDING_SID_OFFSET..];
            format!(
                "{} · Specified {}",
                address(&pair[..bgp::IPV6_LEN])?,
                address(&pair[bgp::IPV6_LEN..bgp::IPV6_PAIR_LEN])?
            )
        }
        (SR_CANDIDATE_STATE | SRV6_BINDING_SID, _) => bail!("{} length is invalid", label(kind)),
        _ => format!("0x{}", hex::encode(bytes)),
    })
}

fn next<'a>(input: &mut &'a [u8]) -> Result<(usize, &'a [u8])> {
    ensure!(
        input.len() >= ls::HEADER_LEN,
        "BGP-LS attribute TLV header is truncated"
    );
    let mut header = *input;
    bgp::ls_tlv(input).map_err(|_| {
        let kind = netnexus_wire::word(&mut header).expect("bounded TLV header");
        anyhow::anyhow!("BGP-LS TLV {kind} length exceeds remaining attribute")
    })
}

pub(super) fn describe(mut bytes: &[u8]) -> Result<(String, Vec<usize>)> {
    let mut labels = Vec::new();
    let mut types = Vec::new();
    let mut errors = Vec::new();
    while !bytes.is_empty() {
        match next(&mut bytes) {
            Err(e) => {
                errors.push(e.to_string());
                break;
            }
            Ok((kind, value)) => {
                types.push(kind);
                match display(kind, value) {
                    Ok(detail) => labels.push(format!("{}={detail}", label(kind))),
                    Err(error) => errors.push(error.to_string()),
                }
            }
        }
    }
    ensure!(errors.is_empty(), "{}", errors.join("; "));
    Ok((labels.join(", "), types))
}
