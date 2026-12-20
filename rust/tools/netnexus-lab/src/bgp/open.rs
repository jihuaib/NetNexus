use super::*;
use bgp::{open_field, role, summary};
use std::fmt::Write;

pub(super) fn afi_name(id: u16) -> String {
    match id {
        afi::IPV4 => "IPv4",
        afi::IPV6 => "IPv6",
        afi::L2VPN => "L2VPN",
        afi::LINK_STATE => "BGP-LS",
        afi::OPAQUE => "Opaque",
        _ => return format!("Unknown ({id})"),
    }
    .into()
}

pub(super) fn safi_name(id: u8) -> String {
    match id {
        safi::UNICAST => "Unicast",
        safi::MULTICAST => "Multicast",
        safi::UNREACHABILITY => "Unreachability",
        safi::LABELED_UNICAST => "Labeled Unicast",
        safi::MDT => "MDT",
        safi::MVPN => "MVPN",
        safi::ENCAP => "Encap",
        safi::VPLS => "VPLS",
        safi::LINK_STATE => "BGP-LS",
        safi::LINK_STATE_VPN => "BGP-LS-VPN",
        safi::EVPN => "EVPN",
        safi::MUP => "MUP",
        safi::VPN_UNICAST => "VPN",
        safi::VPN_MULTICAST => "VPN Multicast",
        safi::RTC => "Route Target Constraints (RTC)",
        safi::FLOWSPEC => "FlowSpec",
        safi::VPN_FLOWSPEC => "VPN FlowSpec",
        safi::SR_POLICY => "SR Policy",
        safi::QP => "QP",
        _ => return format!("Unknown ({id})"),
    }
    .into()
}

pub(super) fn family_name(f: AddressFamily) -> String {
    format!("{}/{}", afi_name(f.afi), safi_name(f.safi))
}

fn describe(code: u8, raw: &[u8], unreach: u8, text: &mut String) -> Result<Value> {
    let mut cap = json!({"code":code,"length":raw.len()});
    let mut fields = Open::default();
    fields.read_capability(code, raw)?;
    match code {
        capability::MULTIPROTOCOL => {
            let f = fields.families[0];
            cap["afi"] = json!(f.afi);
            cap["safi"] = json!(f.safi);
            write!(text, "Multiprotocol Extensions ({})", family_name(f))?;
        }
        capability::ROUTE_REFRESH => text.push_str("Route Refresh"),
        capability::FOUR_OCTET_ASN => {
            cap["as4"] = json!(fields.asn);
            write!(text, "4-octet AS Number (AS{})", fields.asn)?;
        }
        capability::ROLE => {
            let role = fields.role.unwrap_or_default();
            cap["role"] = json!(role);
            let name = if role == role::PEER {
                "Lateral Peer"
            } else {
                summary::role_name(role)
            };
            write!(text, "BGP Role ({name})")?;
        }
        capability::ADD_PATH => {
            text.push_str("ADD-PATH");
            let mut paths = Vec::new();
            for (f, mode) in fields.add_path {
                paths.push(json!({"afi":f.afi,"safi":f.safi,"sendReceive":mode}));
                write!(
                    text,
                    "\n    - {}: {}",
                    family_name(f),
                    summary::direction(mode)
                )?;
            }
            cap["addPaths"] = json!(paths);
        }
        capability::EXTENDED_NEXT_HOP => {
            text.push_str("Extended Next Hop Encoding");
            let mut hops = Vec::new();
            for (f, kind) in fields.extended_next_hop {
                if hops.is_empty() {
                    cap["afi"] = json!(f.afi);
                    cap["safi"] = json!(f.safi);
                    cap["ipType"] = json!(kind);
                }
                hops.push(json!({"afi":f.afi,"safi":f.safi,"ipType":kind}));
                write!(text, "\n    - {}/{}", family_name(f), afi_name(kind))?;
            }
            cap["nextHops"] = json!(hops);
        }
        _ if code == unreach => {
            ensure!(
                raw.len() == 1,
                "Error parsing BGP packet: BGP OPEN capability {code} has invalid length {}",
                raw.len()
            );
            let aggregation = raw[0] & capability::AGGREGATION != 0;
            cap["aggregation"] = json!(aggregation);
            write!(
                text,
                "Enhanced Unreachability Information (Code={code}, A={})",
                u8::from(aggregation)
            )?;
        }
        _ => write!(text, "Unknown ({code})")?,
    }
    Ok(cap)
}

pub(super) fn inspect(frame: &[u8], code: u8) -> Result<(String, Option<Value>)> {
    let mut text = String::new();
    let mut caps = Vec::new();
    let open = Open::inspect(&frame[bgp::HEADER_LEN..], |kind, raw| {
        if caps.is_empty() {
            text.push_str("\nCapabilities:");
        }
        text.push_str("\n  - ");
        caps.push(describe(kind, raw, code, &mut text));
    })
    .map_err(|e| {
        let reason = e.to_string();
        let details = match reason.as_str() {
            "unsupported BGP version" => "Unsupported BGP OPEN version",
            "invalid OPEN optional parameter length" => {
                "BGP OPEN optional parameter length is inconsistent"
            }
            other => other,
        };
        anyhow::anyhow!("Error parsing BGP packet: {details}")
    })?;
    let caps = caps.into_iter().collect::<Result<Vec<_>>>()?;
    let asn = u16::from_be_bytes(frame[open_field::ASN].try_into()?);
    let summary=format!("BGP OPEN Message ({} bytes)\nVersion: {}\nAS: {asn}\nHold Time: {} seconds\nRouter ID: {}{text}",
        frame.len(),bgp::VERSION,open.hold_time,open.router_id);
    Ok((summary, Some(json!(caps))))
}
