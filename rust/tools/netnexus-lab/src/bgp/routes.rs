//! Translate the typed NLRI projections into the mock peer's JSON and text.
use super::*;
use bgp::{link_tlv as ls, mpls, Nlri, NlriDetail, OCTET_BITS};
use std::{fmt::Write, net::Ipv6Addr, sync::LazyLock};

const ADD_PATH_WARNING:&str = "ADD-PATH parsing context did not match NLRI length; parsed as non-ADD-PATH and ignored Path Identifier";

#[derive(Default)]
pub(super) struct Diagnostics {
    pub errors: Vec<String>,
    pub tunnel: Option<u16>,
    pub warnings: Vec<String>,
    pub tunnels: Vec<u16>,
    pub target: bool,
    pub sr_policy: bool,
    pub unreachability: bool,
    pub other_safi: bool,
}

fn evpn(route: &Nlri, fields: &mut Value, text: &mut String, tunnel: Option<u16>) -> Result<()> {
    if let Some(details) = route.evpn() {
        let rd = bgp::distinguisher(&mut details.rd.as_slice())?.0;
        if let Some((_, bits)) = details.gateway {
            *text = format!("evpn:ip-prefix:tag={}:{}", details.tag, details.prefix);
            fields["length"] = json!(bits);
        }
        if let Some((kind, key)) = text.strip_prefix("evpn:").and_then(|s| s.split_once(':')) {
            fields["prefix"] = json!(format!("evpn:{kind}:{rd}:{key}"));
        }
        fields["rd"] = json!(rd);
        fields["warnings"] = json!([]);
        write!(text, "\nRD: {rd}")?;
        let kind = tunnel.map_or("unknown", bgp::evpn::label_type);
        let mut labels = vec![];
        for chunk in details.labels.as_chunks::<{ mpls::LABEL_LEN }>().0 {
            let (raw, label, exp, bottom) = mpls::label_fields(*chunk);
            let desc = format!("MPLS {label}{}", if bottom { "(BOS)" } else { "" });
            let display = match kind {
                "mpls" => desc,
                "vni" => format!("VNI {raw}"),
                _ => format!("{desc}/VNI {raw}"),
            };
            text.push_str(if labels.is_empty() {
                "\nLabels: "
            } else {
                ", "
            });
            text.push_str(&display);
            labels.push(json!({"label":label,"mplsLabel":label,"vni":raw,"raw24":raw,"rawHex":hex::encode(chunk),
                                "exp":exp,"bottom":bottom,"type":kind,"interpretation":kind,"display":display}));
        }
        if !labels.is_empty() {
            fields["labels"] = Value::Array(labels);
        }
        if matches!(route.raw[0], bgp::evpn::MAC_IP | bgp::evpn::IP_PREFIX) {
            write!(text, "\nESI: {}", details.esi)?;
        }
        if let Some((address, _)) = details.gateway {
            write!(text, "\nGateway IP: {address}")?;
        }
    } else if let [kind, len, body @ ..] = route.raw.as_slice() {
        let raw = hex::encode(body);
        fields["prefix"] = json!(raw);
        fields["warnings"] = json!([]);
        fields["length"] = json!(len);
        fields["nlriLength"] = json!(len);
        *text = if body.is_empty() {
            "-".into()
        } else {
            format!("evpn:type-{kind}:0x{raw}")
        };
    }
    Ok(())
}

fn link_state(route: &Nlri, data: &mut Value, text: &mut String) -> Result<()> {
    let link = bgp::LinkState::read(&route.raw, route.family.safi == safi::LINK_STATE_VPN)?;
    let raw = &route.raw[bgp::link_tlv::HEADER_LEN..];
    let len = raw.len() - link.rd.map_or(0, |_| bgp::RD_LEN);
    data["length"] = json!(len * OCTET_BITS);
    data["nlriLength"] = json!(raw.len());
    data["rawNlri"] = json!(hex::encode(raw));
    data["routeType"] = json!(link.kind);
    data["protocolId"] = json!(link.protocol);
    data["identifier"] = json!(format!("0x{:016x}", link.identifier));
    data["rd"] = json!(link
        .rd
        .map(|rd| bgp::distinguisher(&mut rd.as_slice()).map(|x| x.0))
        .transpose()?);
    data["warnings"] = json!([]);
    let mut descriptors = link.descriptors;
    while !descriptors.is_empty() {
        let (kind, v) = bgp::ls_tlv(&mut descriptors)?;
        match kind {
            ls::SRV6_SID_INFO if v.len() == bgp::IPV6_LEN => {
                data["lsSid"] = json!(Ipv6Addr::from(<[u8; bgp::IPV6_LEN]>::try_from(v)?))
            }
            ls::MULTI_TOPOLOGY if v.len() == size_of::<u16>() => {
                data["mtId"] = json!(netnexus_wire::word(&mut &v[..])? & ls::MULTI_TOPOLOGY_MASK)
            }
            ls::IP_REACHABILITY if !v.is_empty() => data["length"] = json!(v[0]),
            ls::SR_POLICY if link.kind == bgp::link_nlri::SR_POLICY => {
                let descriptor = bgp::LinkState::policy_descriptor(v)?;
                *text = text.replace(
                    &format!("Unknown ({kind})={}", hex::encode(v)),
                    &format!("SR Policy Candidate Path Descriptor={descriptor}"),
                );
                data["prefix"] = json!(text);
            }
            _ => {}
        }
    }
    Ok(())
}

fn project(
    route: &Nlri,
    raw: &[u8],
    withdraw: bool,
    mp: bool,
    tunnel: Option<u16>,
) -> Result<(Value, String)> {
    let f = route.family;
    let mut data = json!({"pathId":route.path_id.unwrap_or(0)});
    let mut text = route.display_prefix();
    if mp {
        data["rd"] = Value::Null;
    }
    if let Some((ip, bits)) = route.prefix {
        data["prefix"] = json!(ip);
        data["length"] = json!(bits);
        if matches!(
            f.safi,
            safi::LABELED_UNICAST | safi::VPN_UNICAST | safi::VPN_MULTICAST
        ) {
            data["rd"] = json!(route
                .rd
                .map(|rd| bgp::distinguisher(&mut rd.as_slice()).map(|x| x.0))
                .transpose()?);
            data["rawNlri"] = json!(hex::encode(&raw[1..]));
            // Withdrawals have a compatibility field, not a forwarding label.
            if !withdraw {
                data["labels"] = Value::Array(
                    raw[1..]
                        .as_chunks::<{ mpls::LABEL_LEN }>()
                        .0
                        .iter()
                        .take(route.labels.len())
                        .map(|chunk| {
                            let (_, label, exp, bottom) = mpls::label_fields(*chunk);
                            json!({"label":label,"exp":exp,"bottom":bottom})
                        })
                        .collect(),
                );
            }
            data["warnings"] = json!([]);
        }
    } else {
        data["prefix"] = json!(text);
        match route.detail() {
            Some(NlriDetail::Qp(q)) => {
                data["prefix"] = json!(q.ip);
                data["length"] = json!(q.mask);
                data["dqpn"] = json!(q.dqpn);
            }
            Some(NlriDetail::Unreachability(u)) => {
                data["prefix"] = json!(u.ip);
                data["length"] = json!(u.mask);
                data["nlriLength"] = json!(raw.len() - size_of::<u16>());
                if !withdraw {
                    data["reporters"] = json!(u.reporters);
                }
            }
            Some(NlriDetail::Mdt(m)) => {
                data["length"] = json!(raw[0]);
                data["rd"] = json!(m.rd);
                data["rawNlri"] = json!(hex::encode(&raw[1..]));
            }
            Some(NlriDetail::SrPolicy(_)) => {
                data["length"] = json!(raw[0]);
                data["warnings"] = json!([]);
            }
            _ if f.afi == afi::LINK_STATE => link_state(route, &mut data, &mut text)?,
            _ if matches!(f.safi, safi::FLOWSPEC | safi::VPN_FLOWSPEC) => {
                let start = if raw[0] >= bgp::flow_spec::EXTENDED_LENGTH {
                    size_of::<u16>()
                } else {
                    1
                };
                let payload = &raw[start..];
                data["length"] = json!(payload.len());
                data["nlriLength"] = json!(payload.len());
                data["rawNlri"] = json!(hex::encode(payload));
                data["warnings"] = json!([]);
            }
            _ if f.safi == safi::MVPN || f.safi == safi::EVPN => {
                let payload = &raw[bgp::mvpn::HEADER_LEN..];
                data["routeType"] = json!(route.route_type());
                data["length"] = json!(payload.len());
                data["nlriLength"] = json!(payload.len());
                data["rawNlri"] = json!(hex::encode(payload));
                if f.safi == safi::MVPN {
                    data["prefix"] = data["rawNlri"].clone();
                    data["warnings"] = json!([]);
                } else {
                    evpn(route, &mut data, &mut text, tunnel)?;
                    return Ok((data, text));
                }
            }
            _ => {
                data["rawNlri"] = json!(hex::encode(raw));
            }
        }
    }
    if let Some(rd) = data["rd"].as_str() {
        write!(text, "\nRD: {rd}")?;
    }
    if let Some(NlriDetail::Mvpn(m)) = route.detail() {
        write!(text, "\nRD: {}", m.rd)?;
    }
    if let Some(items) = data["reporters"].as_array() {
        for (i, r) in items.iter().enumerate() {
            write!(
                text,
                "\nReporter {}: {} AS{}",
                i + 1,
                r["routerId"].as_str().unwrap_or_default(),
                r["asn"]
            )?;
            if !r["reason"].is_null() {
                static REASONS: LazyLock<Value> = LazyLock::new(|| {
                    serde_json::from_str(include_str!(
                        "../../../../../shared/bgpUnreachability.json"
                    ))
                    .expect("unreachability registry")
                });
                let reason = &r["reason"];
                let name = REASONS["reasons"][reason.to_string()]
                    .as_str()
                    .unwrap_or("Unknown");
                write!(text, ", Reason {reason} ({name})")?;
            }
            if let Some(ts) = r["timestamp"].as_str() {
                write!(text, ", Timestamp {ts}")?;
            }
        }
    }
    if !withdraw && !route.labels.is_empty() {
        write!(
            text,
            "\nLabels: {}(BOS)",
            route
                .labels
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )?;
    }
    Ok((data, text))
}

// A peer can announce ADD-PATH and still send a complete legacy sequence.
// Prefer the explicit direction, falling back only for an unambiguous parse.
fn choose_context(bytes: &[u8], family: AddressFamily, ctx: &Context) -> Option<Context> {
    if !ctx.add_path.contains(&family) || bytes.is_empty() {
        return None;
    }
    let valid = |context: &Context| {
        let mut part = bytes;
        while !part.is_empty() {
            if bgp::decode_nlri(&mut part, family, context).is_err() {
                return false;
            }
        }
        true
    };
    if valid(ctx) {
        return None;
    }
    let mut plain = ctx.clone();
    plain.add_path.retain(|f| *f != family);
    valid(&plain).then_some(plain)
}

fn classic(
    mut bytes: &[u8],
    ctx: &Context,
    withdraw: bool,
    fallback: bool,
    text: &mut String,
    diagnostics: &mut Diagnostics,
) -> Result<Vec<Value>> {
    let mut list = Vec::new();
    let label = if withdraw { "Withdrawn route" } else { "NLRI" };
    while !bytes.is_empty() {
        let mut errors = Vec::new();
        let route = Nlri::inspect_classic(&mut bytes, ctx, &mut errors);
        let index = list.len() + 1;
        diagnostics
            .errors
            .extend(errors.iter().map(|e| format!("{label} {index}: {e}")));
        let Some(route) = route else {
            break;
        };
        if list.is_empty() {
            text.push_str(if withdraw {
                "\nWithdrawn Routes:"
            } else {
                "\nRoutes:"
            });
        }
        let (prefix, bits) = route.prefix.expect("classic IPv4 route");
        let id = route.path_id.unwrap_or_default();
        write!(text, "\n  - {prefix}")?;
        if bits <= bgp::IPV4_BITS {
            write!(text, "/{bits}")?;
        }
        if id != 0 && !withdraw {
            write!(text, "\n    Path ID: {id}")?;
        }
        if !errors.is_empty() {
            write!(text, "\n    Errors: {}", errors.join("; "))?;
        }
        let mut value = json!({"prefix":prefix,"length":bits,"pathId":id});
        if fallback {
            value["warnings"] = json!([ADD_PATH_WARNING]);
            write!(text, "\n    Warnings: {ADD_PATH_WARNING}")?;
        }
        list.push(value);
    }
    Ok(list)
}

pub(super) fn list(
    mut bytes: &[u8],
    f: AddressFamily,
    ctx: &Context,
    withdraw: bool,
    mp: bool,
    text: &mut String,
    diagnostics: &mut Diagnostics,
) -> Result<Vec<Value>> {
    let fallback = choose_context(bytes, f, ctx);
    let ctx = fallback.as_ref().unwrap_or(ctx);
    if !mp {
        return classic(bytes, ctx, withdraw, fallback.is_some(), text, diagnostics);
    }
    let mut list = Vec::new();
    if !bytes.is_empty() {
        text.push_str("\n    - Routes:");
    }
    let indent = "      ";
    while !bytes.is_empty() {
        let before = bytes;
        let mut errors = Vec::new();
        let route = match bgp::decode_nlri(&mut bytes, f, ctx) {
            Ok(route) => route,
            Err(err) => {
                if let Some(missing) = err.downcast_ref::<bgp::MissingLabel>() {
                    errors.push(format!(
                        "Labeled Unicast NLRI length is too short: {}",
                        missing.prefix.1
                    ));
                    errors.push(missing.to_string());
                    Nlri {
                        family: f,
                        path_id: missing.path_id,
                        prefix: Some(missing.prefix),
                        ..Default::default()
                    }
                } else if f.safi == safi::EVPN
                    && before.len() >= bgp::evpn::HEADER_LEN
                    && !ctx.add_path.contains(&f)
                {
                    // An unknown route may declare more octets than remain in the
                    // MP attribute. Show its bounded value, never the following TLV.
                    bytes = &[];
                    Nlri {
                        family: f,
                        raw: before.to_vec(),
                        ..Default::default()
                    }
                } else {
                    return Err(err);
                }
            }
        };
        let skip = if route.path_id.is_some() {
            size_of::<u32>()
        } else {
            0
        };
        let (mut item, description) = project(
            &route,
            &before[skip..before.len() - bytes.len()],
            withdraw,
            mp,
            diagnostics.tunnel,
        )?;
        let mut lines = description.lines();
        write!(text, "\n{indent}- {}", lines.next().unwrap_or_default())?;
        if let Some(id) = route.path_id.filter(|&x| x != 0 && (mp || !withdraw)) {
            write!(text, "\n{indent}  Path ID: {id}")?;
        }
        for detail in lines {
            write!(text, "\n{indent}  {detail}")?;
        }
        if fallback.is_some() {
            item["warnings"] = json!([ADD_PATH_WARNING]);
            write!(text, "\n{indent}  Warnings: {ADD_PATH_WARNING}")?;
        }
        if !errors.is_empty() {
            let index = list.len() + 1;
            let attr = if withdraw {
                "MP_UNREACH_NLRI"
            } else {
                "MP_REACH_NLRI"
            };
            write!(text, "\n{indent}  Errors: {}", errors.join("; "))?;
            if let Some(raw) = item["rawNlri"].as_str().filter(|s| !s.is_empty()) {
                write!(text, "\n{indent}  Raw: {raw}")?;
            } else {
                errors.push("NLRI value is empty".into());
            }
            diagnostics
                .errors
                .extend(errors.iter().map(|e| format!("{attr}: NLRI {index}: {e}")));
        }
        if f.safi == safi::EVPN && route.raw.len() == bgp::evpn::HEADER_LEN {
            let index = list.len() + 1;
            let attr = if withdraw {
                "MP_UNREACH_NLRI"
            } else {
                "MP_REACH_NLRI"
            };
            diagnostics
                .errors
                .push(format!("{attr}: NLRI {index}: NLRI value is empty"));
        }
        list.push(item);
    }
    Ok(list)
}

pub(super) fn multiprotocol(
    mut input: &[u8],
    ctx: &Context,
    withdraw: bool,
    text: &mut String,
    diagnostics: &mut Diagnostics,
) -> Result<Value> {
    use netnexus_wire::{number, take};
    let min_len = if withdraw {
        bgp::AFI_SAFI_LEN
    } else {
        bgp::AFI_SAFI_LEN + 2
    };
    let attr = if withdraw {
        "MP_UNREACH_NLRI"
    } else {
        "MP_REACH_NLRI"
    };
    ensure!(
        input.len() >= min_len,
        "Error parsing BGP packet: {attr} header is truncated"
    );
    let family = AddressFamily::read(&mut input)?;
    let mut data = json!(family);
    let name = open::family_name(family);
    if withdraw {
        write!(text, "\n    - ({name})")?;
    } else {
        let [len] = number(&mut input)?;
        ensure!(
            input.len() > usize::from(len),
            "Error parsing BGP packet: MP_REACH_NLRI next hop is truncated"
        );
        let size = usize::from(len);
        let v6 = matches!(size, bgp::IPV6_LEN | bgp::IPV6_PAIR_LEN);
        match (family.afi, family.safi) {
            (afi::IPV4 | afi::IPV6, safi::SR_POLICY) => ensure!(
                size == bgp::IPV4_LEN || v6,
                "Error parsing BGP packet: Invalid SR Policy next-hop length"
            ),
            (afi::IPV4 | afi::IPV6, safi::UNREACHABILITY) => ensure!(
                if family.afi == afi::IPV4 {
                    size == bgp::IPV4_LEN
                } else {
                    v6
                },
                "Error parsing BGP packet: Invalid Unreachability next-hop length"
            ),
            _ => {}
        }
        let raw = take(&mut input, size)?;
        let [_reserved] = number(&mut input)?;
        let vpn = matches!(family.safi, safi::VPN_UNICAST | safi::VPN_MULTICAST);
        let rd_v6 = bgp::RD_LEN + bgp::IPV6_LEN;
        let valid = !vpn || [0, bgp::RD_LEN + bgp::IPV4_LEN, rd_v6, 2 * rd_v6].contains(&size);
        let hop = match bgp::next_hop(raw) {
            Ok((hop, local)) if valid => {
                let mut value = hop.map(|ip| ip.to_string()).unwrap_or_default();
                if let Some(local) = local {
                    write!(value, ", {local}")?;
                }
                value
            }
            _ => hex::encode(raw),
        };
        data["nextHopLength"] = json!(len);
        data["nextHop"] = json!(hop);
        write!(text, "\n    - ({name}: {hop})")?;
    }
    let routes = list(input, family, ctx, withdraw, true, text, diagnostics)?;
    diagnostics.other_safi |= family.safi != safi::UNREACHABILITY;
    diagnostics.unreachability |= family.safi == safi::UNREACHABILITY;
    diagnostics.sr_policy |= !withdraw && !routes.is_empty() && family.safi == safi::SR_POLICY;
    let (key, count) = if withdraw {
        ("withdrawnRoutes", "withdrawnCount")
    } else {
        ("nlri", "nlriCount")
    };
    data[count] = json!(routes.len());
    data[key] = Value::Array(routes);
    Ok(data)
}
