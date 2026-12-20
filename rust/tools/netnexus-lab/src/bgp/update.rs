use super::*;
use bgp::{attr, summary, AttributeRef, Origin, UpdateSections};
use std::fmt::Write;

pub(super) fn empty() -> Value {
    json!({"valid":true,"error":"","nlri":[],"nlriCount":0,"withdrawnRoutes":[],"withdrawnCount":0,
        "pathAttrTypes":[],"pathAttrCount":0,"pathAttributes":[],"prefixSid":null,"mpUnreach":null,"mpReach":null})
}

fn path_attribute(
    a: &AttributeRef,
    raw: &[u8],
    ctx: &Context,
    state: &mut Value,
    text: &mut String,
    diagnostics: &mut routes::Diagnostics,
) -> Result<Value> {
    let mut out = json!({"flags":a.flags,"typeCode":a.code,"length":a.value.len(),"valueHex":hex::encode(a.value)});
    let label = match a.code {
        attr::LINK_STATE => "BGP-LS",
        attr::LARGE_COMMUNITIES => "UNKNOWN",
        _ => summary::attribute_name(a.code),
    };
    if label == "UNKNOWN" {
        write!(text, "\n  - Unknown ({})", a.code)?;
    } else {
        write!(text, "\n  - {label}")?;
    }
    if let Some(problem) = a.inspection_error() {
        diagnostics.errors.push(format!("{label}: {problem}"));
        if matches!(
            a.code,
            attr::ORIGIN | attr::NEXT_HOP | attr::MED | attr::LOCAL_PREF | attr::OTC
        ) {
            text.push_str(": undefined");
        }
        return Ok(out);
    }
    match a.code {
        attr::MP_REACH | attr::MP_UNREACH => {
            let withdraw = a.code == attr::MP_UNREACH;
            let key = if withdraw { "mpUnreach" } else { "mpReach" };
            let mp = routes::multiprotocol(a.value, ctx, withdraw, text, diagnostics)?;
            if state[key].is_null() {
                state[key] = mp;
            }
        }
        attr::PREFIX_SID => {
            let prefix = extensions::prefix_sid(a.value)?;
            write!(
                text,
                ": {}",
                prefix["formatted"].as_str().unwrap_or_default()
            )?;
            if state["prefixSid"].is_null() {
                state["prefixSid"] = prefix;
            }
        }
        attr::AS_PATH | attr::AS4_PATH => {
            let (segments, issue) = bgp::AsSegment::inspect_path(a.value, a.code == attr::AS_PATH);
            if let Some(problem) = issue {
                diagnostics.errors.push(format!("{label}: {problem}"));
            }
            let flat = segments
                .iter()
                .flat_map(|s| s.asns.iter())
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" ");
            out["asPath"] = json!(flat);
            write!(
                text,
                ": {}",
                summary::as_path(&bgp::Attributes {
                    segments,
                    ..Default::default()
                })
                .to_string()
                .replace(',', " ")
            )?;
        }
        attr::OTC => write!(text, ": {}", u32::from_be_bytes(a.value.try_into()?))?,
        attr::AGGREGATOR | attr::AS4_AGGREGATOR => {
            let (number, address) = a.aggregator()?;
            write!(text, ": AS {number}, {address}")?;
        }
        attr::PMSI_TUNNEL => {
            if let [_, kind, ..] = a.value {
                write!(text, ": {}", summary::pmsi_name(*kind))?;
            } else {
                text.push_str(": null");
            }
            if let [_, _, label @ ..] = a.value {
                if let Some(word) = label.first_chunk::<{ bgp::mpls::LABEL_LEN }>() {
                    let (raw, label, _, bottom) = bgp::mpls::label_fields(*word);
                    if raw != 0 {
                        write!(
                            text,
                            " MPLS {label}{}/VNI {raw}",
                            if bottom { "(BOS)" } else { "" }
                        )?;
                    }
                }
            }
            if a.value.len() < 2 + bgp::mpls::LABEL_LEN {
                diagnostics.errors.push(format!(
                    "PMSI_TUNNEL: PMSI Tunnel attribute is truncated: {} octets",
                    a.value.len()
                ));
            }
        }
        attr::TUNNEL_ENCAP => {
            let mut input = a.value;
            let mut names = Vec::new();
            while !input.is_empty() {
                let (kind, _) = bgp::ls_tlv(&mut input)?;
                diagnostics.tunnels.push(u16::try_from(kind)?);
                names.push(summary::tunnel_name(u16::try_from(kind)?));
            }
            write!(text, ": {}", names.join(", "))?;
        }
        _ => {
            // Decode individual attributes to keep repetitions and order intact.
            let fields = bgp::decode_attributes(raw, ctx)?;
            let scalar = if let Some(o) = fields.origin {
                Some((
                    "origin",
                    json!(match o {
                        Origin::Igp => "IGP",
                        Origin::Egp => "EGP",
                        Origin::Incomplete => "INCOMPLETE",
                    }),
                ))
            } else if let Some(hop) = fields.next_hop {
                Some(("nextHop", json!(hop)))
            } else if let Some(med) = fields.med {
                Some(("med", json!(med)))
            } else {
                fields.local_pref.map(|n| ("localPref", json!(n)))
            };
            if let Some((key, v)) = scalar {
                write!(
                    text,
                    ": {}",
                    v.as_str()
                        .map(String::from)
                        .unwrap_or_else(|| v.to_string())
                )?;
                out[key] = v;
            }
            if let Some(ip) = fields.originator_id {
                write!(text, ": {ip}")?;
            }
            if a.code == attr::CLUSTER_LIST {
                write!(
                    text,
                    ": {}",
                    fields
                        .cluster_list
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                )?;
            }
            if a.code == attr::COMMUNITIES {
                diagnostics.target |= fields.communities.contains(&bgp::well_known::NO_ADVERTISE);
                let numbers = fields
                    .communities
                    .iter()
                    .map(|n| format!("{}:{}", n >> u16::BITS, n & u32::from(u16::MAX)))
                    .collect::<Vec<_>>();
                let display = numbers
                    .iter()
                    .zip(&fields.communities)
                    .map(|(s, &value)| {
                        summary::standard_community(value)
                            .map_or_else(|| s.to_string(), |name| format!("{s} ({name})"))
                    })
                    .collect::<Vec<_>>();
                write!(text, ": {}", display.join(" "))?;
                out["communities"] = json!(numbers);
            }
            if a.code == attr::EXTENDED_COMMUNITIES {
                diagnostics.target |= fields.extended_communities.iter().any(|raw| {
                    matches!(
                        bgp::ExtendedCommunity::from(*raw),
                        bgp::ExtendedCommunity::Target {
                            kind: bgp::TargetKind::RouteTarget,
                            administrator: bgp::Administrator::Ip(_),
                            ..
                        }
                    )
                });
                let items = fields
                    .extended_communities
                    .into_iter()
                    .map(extensions::community)
                    .collect::<Vec<_>>();
                write!(
                    text,
                    ": {}",
                    items
                        .iter()
                        .filter_map(|c| c["formatted"].as_str())
                        .collect::<Vec<_>>()
                        .join(" ")
                )?;
                out["extendedCommunities"] = Value::Array(items);
            }
        }
    }
    Ok(out)
}

pub(super) fn inspect(frame: &[u8], ctx: &Context, state: &mut Value) -> Result<String> {
    let s = UpdateSections::inspect(&frame[bgp::HEADER_LEN..])
        .map_err(|e| anyhow::anyhow!("Error parsing BGP packet: {e}"))?;
    let mut text = format!("BGP UPDATE Message ({} bytes)", frame.len());
    let header_len = text.len();
    let mut diagnostics = routes::Diagnostics::default();
    let mut attrs = s.attributes;
    let mut records = Vec::new();
    let mut link_types = None;
    while !attrs.is_empty() {
        let raw = attrs;
        let a = match AttributeRef::inspect(&mut attrs) {
            Ok(a) => a,
            Err(issue) => {
                diagnostics.errors.push(issue.into());
                break;
            }
        };
        if a.code == attr::EXTENDED_COMMUNITIES {
            diagnostics.tunnel = a
                .value
                .as_chunks::<{ bgp::extended_community::LEN }>()
                .0
                .iter()
                .find_map(|raw| match bgp::ExtendedCommunity::from(*raw) {
                    bgp::ExtendedCommunity::Encapsulation(kind) => Some(kind),
                    _ => None,
                })
                .or(diagnostics.tunnel);
        }
        let link = if a.code == attr::LINK_STATE {
            match link_state::describe(a.value) {
                Ok((value, types)) => {
                    link_types.get_or_insert(types);
                    Some(value)
                }
                Err(error) => {
                    // RFC 9552 §8.2.2 keeps other path attributes and MP NLRI.
                    diagnostics
                        .warnings
                        .push(format!("Discarded BGP-LS Attribute: {error}"));
                    continue;
                }
            }
        } else {
            None
        };
        records.push((a, &raw[..raw.len() - attrs.len()], link));
    }
    let mut classic = routes::Diagnostics::default();
    let withdrawn = routes::list(
        s.withdrawn,
        AddressFamily::IPV4_UNICAST,
        ctx,
        true,
        false,
        &mut text,
        &mut classic,
    )?;
    let mut codes = Vec::new();
    let mut paths = Vec::new();
    if !records.is_empty() {
        text.push_str("\nPath Attributes:");
    }
    for (a, raw, link) in records {
        codes.push(a.code);
        paths.push(path_attribute(
            &a,
            raw,
            ctx,
            state,
            &mut text,
            &mut diagnostics,
        )?);
        if let Some(value) = link {
            write!(text, ": {value}")?;
        }
    }
    let nlri = routes::list(
        s.announced,
        AddressFamily::IPV4_UNICAST,
        ctx,
        false,
        false,
        &mut text,
        &mut classic,
    )?;
    if diagnostics.sr_policy {
        if diagnostics.tunnels != [bgp::SR_POLICY_TUNNEL] {
            diagnostics
                .errors
                .push("SR Policy requires a single Type 15 tunnel".into());
        }
        if !diagnostics.target {
            diagnostics.errors.push(
                "SR Policy requires NO_ADVERTISE or an IPv4 address-specific Route Target".into(),
            );
        }
    }
    if diagnostics.unreachability
        && (diagnostics.other_safi || !s.withdrawn.is_empty() || !s.announced.is_empty())
    {
        diagnostics
            .errors
            .push("Unreachability cannot be mixed with another SAFI in one UPDATE".into());
    }
    if state["mpReach"]["afi"] == afi::LINK_STATE {
        let types = link_types.unwrap_or_default();
        let sids = state["mpReach"]["nlri"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|n| !n["lsSid"].is_null())
            .collect::<Vec<_>>();
        if !sids.is_empty() && !types.contains(&bgp::link_tlv::ENDPOINT_BEHAVIOR) {
            diagnostics.warnings.push(format!(
                "BGP-LS: SRv6 SID is missing Endpoint Behavior TLV ({})",
                bgp::link_tlv::ENDPOINT_BEHAVIOR
            ));
        }
        if sids
            .iter()
            .any(|n| n["protocolId"] == bgp::link_protocol::BGP)
            && !types.contains(&bgp::link_tlv::PEER_NODE_SID)
        {
            diagnostics.warnings.push(format!(
                "BGP-LS: SRv6 BGP EPE SID is missing PeerNode SID TLV ({})",
                bgp::link_tlv::PEER_NODE_SID
            ));
        }
    }
    for warning in diagnostics.warnings.iter().rev() {
        text.insert_str(header_len, &format!("\nWarning: {warning}"));
    }
    diagnostics.errors.extend(classic.errors);
    if !diagnostics.errors.is_empty() {
        let error = diagnostics.errors.join("; ");
        text.insert_str(header_len, &format!("\nInvalid: {error}"));
        state["valid"] = json!(false);
        state["error"] = json!(error);
    }
    state["pathAttrCount"] = json!(paths.len());
    state["pathAttrTypes"] = json!(codes);
    state["pathAttributes"] = Value::Array(paths);
    state["withdrawnCount"] = json!(withdrawn.len());
    state["withdrawnRoutes"] = Value::Array(withdrawn);
    state["nlriCount"] = json!(nlri.len());
    state["nlri"] = Value::Array(nlri);
    Ok(text)
}
