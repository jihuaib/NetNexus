use crate::RIB_NAMES;
use netnexus_bgp_codec::{afi, safi, AddressFamily};
use netnexus_bmp_codec::peer_flags;
use serde_json::Value;
use std::fmt::Write;

const MAX_COLUMN_WIDTH: usize = 80;
const ELLIPSIS: &str = "...";

pub(super) fn af_id(keyword: &str) -> Result<u8, String> {
    let name = keyword.replace('-', "_");
    (1..=u8::MAX)
        .map_while(AddressFamily::from_app_id)
        .find(|af| af.name().eq_ignore_ascii_case(&name))
        .map(AddressFamily::app_id)
        .ok_or_else(|| format!("af {keyword}不支持"))
}

pub(super) fn rib_id(keyword: &str) -> Result<usize, String> {
    RIB_NAMES
        .iter()
        .position(|k| k.eq_ignore_ascii_case(keyword))
        .map(|i| i + 1)
        .ok_or_else(|| format!("rib必须是{}", RIB_NAMES.join("|")))
}

pub(super) fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn from_id(id: &Value) -> Option<AddressFamily> {
    AddressFamily::from_app_id(number(id)?.try_into().ok()?)
}

pub(super) fn family(row: &Value) -> Option<AddressFamily> {
    let field = |key: &str| number(&row[key]).or_else(|| number(&row["routeScopes"][0][key]));
    match (field("afi"), field("safi")) {
        (Some(afi), Some(safi)) => Some(AddressFamily {
            afi: afi.try_into().ok()?,
            safi: safi.try_into().ok()?,
        }),
        _ => from_id(&row["addrFamilyType"]),
    }
}

pub(super) fn family_name(row: &Value) -> String {
    let af = family(row);
    let name = row["addrFamilyName"].as_str().unwrap_or_default();
    // The collector also emits the codec's machine name. Prefer human-readable
    // labels, retaining device-specific names for private address families.
    if !name.is_empty() && af.is_none_or(|f| f.name() != name) {
        return name.into();
    }
    let Some(AddressFamily { afi, safi }) = af else {
        return "未知地址族".into();
    };
    let unknown = || format!("AFI {afi} / SAFI {safi}");
    let prefix = match afi {
        afi::IPV4 => "IPv4",
        afi::IPV6 => "IPv6",
        afi::L2VPN => "L2VPN",
        afi::LINK_STATE => "BGP-LS",
        afi::OPAQUE => "Opaque",
        _ => return unknown(),
    };
    let suffix = match safi {
        safi::UNICAST => "Unicast",
        safi::MULTICAST => "Multicast",
        safi::LABELED_UNICAST => "Labeled Unicast",
        safi::MVPN => "MVPN",
        safi::ENCAP => "Encap",
        safi::VPLS => "VPLS",
        safi::MDT => "MDT",
        safi::EVPN => "EVPN",
        safi::LINK_STATE if afi == afi::LINK_STATE => return "BGP-LS".into(),
        safi::LINK_STATE_VPN if afi == afi::LINK_STATE => return "BGP-LS-VPN".into(),
        safi::LINK_STATE => "BGP-LS",
        safi::LINK_STATE_VPN => "BGP-LS-VPN",
        safi::SR_POLICY => "SR Policy",
        safi::UNREACHABILITY => "Unreachability",
        safi::MUP => "MUP",
        safi::VPN_UNICAST if afi == afi::IPV4 => return "VPNV4".into(),
        safi::VPN_UNICAST if afi == afi::IPV6 => return "VPNV6".into(),
        safi::VPN_UNICAST => "VPN",
        safi::VPN_MULTICAST => "VPN Multicast",
        safi::RTC => "Route Target Constraints (RTC)",
        safi::FLOWSPEC => "FlowSpec",
        safi::VPN_FLOWSPEC => "VPN FlowSpec",
        safi::QP if afi == afi::OPAQUE => "Key-Value",
        safi::QP => "QP",
        _ => return unknown(),
    };
    format!("{prefix} {suffix}")
}

fn af_label(id: &Value) -> String {
    from_id(id)
        .map(|f| f.name().to_ascii_lowercase().replace('_', "-"))
        .unwrap_or_else(|| cell(id))
}

fn rib_label(id: &Value) -> String {
    number(id)
        .and_then(|n| usize::try_from(n).ok()?.checked_sub(1))
        .and_then(|i| RIB_NAMES.get(i))
        .map(|s| (*s).into())
        .unwrap_or_else(|| cell(id))
}

pub(super) fn report_rib(row: &Value) -> String {
    // Rust splits statistics into separate reports by policy stage during ingest.
    if !row["ribType"].is_null() {
        return rib_label(&row["ribType"]);
    }
    let session = &row["session"];
    let flags = [
        &row["effectiveSessionFlags"],
        &row["sessionFlags"],
        &row["effectiveFlags"],
        &session["effectiveSessionFlags"],
        &session["sessionFlags"],
        &row["rawSessionFlags"],
        &row["rawFlags"],
        &session["rawSessionFlags"],
    ]
    .into_iter()
    .find_map(number);
    let (outbound, post_policy) = match flags {
        Some(flags) => (
            flags & u64::from(peer_flags::ADJ_RIB_OUT) != 0,
            flags & u64::from(peer_flags::POST_POLICY) != 0,
        ),
        None => {
            let outbound = row["ribDirection"] == "rib-out";
            (outbound, !outbound)
        }
    };
    let [pre_in, post_in, _, pre_out, post_out] = *RIB_NAMES;
    match (outbound, post_policy) {
        (false, false) => pre_in,
        (false, true) => post_in,
        (true, false) => pre_out,
        (true, true) => post_out,
    }
    .into()
}

pub(super) fn cell(value: &Value) -> String {
    match value {
        Value::Null => "-".into(),
        Value::String(s) if !s.is_empty() => s.clone(),
        Value::String(_) => "-".into(),
        Value::Array(_) => labels(value, cell),
        _ => value.to_string(),
    }
}

fn labels(value: &Value, render: fn(&Value) -> String) -> String {
    value
        .as_array()
        .map(|items| items.iter().map(render).collect::<Vec<_>>().join(","))
        .unwrap_or_else(|| "-".into())
}

pub(super) fn remote(client: &Value) -> String {
    format!(
        "{}:{}",
        cell(&client["remoteIp"]),
        cell(&client["remotePort"])
    )
}

pub(super) fn list(group: super::Group, rows: &[Value]) -> String {
    use super::Group::*;
    let headers: &[&str] = match group {
        Client => &["ID", "SysName", "Local", "Remote"],
        Session => &["ID", "PeerIP", "PeerAS", "State", "AFs", "RIBs"],
        Instance => &["ID", "RD", "AF", "PeerIP", "PeerAS", "State", "RIBs"],
        SessionReport => &["ID", "Peer", "RIB", "Stats", "TLVs", "UpdatedAt"],
        InstanceReport => &["ID", "Instance", "Stats", "TLVs", "UpdatedAt"],
    };
    let values = rows
        .iter()
        .map(|row| {
            let field = |key: &str| cell(&row[key]);
            let size = |key: &str| row[key].as_array().map_or(0, Vec::len).to_string();
            let id = field("__cliId");
            match group {
                Client => vec![
                    id,
                    field("sysName"),
                    format!("{}:{}", field("localIp"), field("localPort")),
                    remote(row),
                ],
                Session => vec![
                    id,
                    field("sessionIp"),
                    field("sessionAs"),
                    field("sessionState"),
                    labels(&row["enabledAddrFamilyTypes"], af_label),
                    labels(&row["ribTypes"], rib_label),
                ],
                Instance => vec![
                    id,
                    field("instanceRd"),
                    family_name(row),
                    field("instanceIp"),
                    field("instanceAs"),
                    field("instanceState"),
                    labels(&row["ribTypes"], rib_label),
                ],
                SessionReport => {
                    let session = &row["session"];
                    let peer = format!(
                        "{} AS {}",
                        cell(&session["sessionIp"]),
                        cell(&session["sessionAs"])
                    );
                    vec![
                        id,
                        peer,
                        report_rib(row),
                        size("statistics"),
                        size("tlvs"),
                        field("updatedAt"),
                    ]
                }
                InstanceReport => {
                    let instance = &row["instance"];
                    let label = format!(
                        "{} {}",
                        cell(&instance["instanceType"]),
                        cell(&instance["instanceRd"])
                    );
                    vec![
                        id,
                        label,
                        size("statistics"),
                        size("tlvs"),
                        field("updatedAt"),
                    ]
                }
            }
        })
        .collect();
    table(headers, values)
}

pub(super) fn json(value: &Value) -> String {
    format!("{value:#}\r\n")
}

pub(super) fn clean(text: &str) -> String {
    text.replace(char::is_control, " ")
}

// CLI widths match the UTF-16 length used by the existing command interface.
fn pad(out: &mut String, text: &str, width: usize, truncate: bool) {
    let size = text.encode_utf16().count();
    if truncate && size > width {
        let limit = if width > ELLIPSIS.len() {
            width - ELLIPSIS.len()
        } else {
            width
        };
        let mut used = 0;
        for c in text.chars() {
            if used + c.len_utf16() > limit {
                break;
            }
            used += c.len_utf16();
            out.push(c);
        }
        out.extend(std::iter::repeat_n(' ', limit - used));
        if width > ELLIPSIS.len() {
            out.push_str(ELLIPSIS);
        }
    } else {
        out.push_str(text);
        out.extend(std::iter::repeat_n(' ', width.saturating_sub(size)));
    }
}

pub(in crate::cli) fn table(headers: &[&str], rows: Vec<Vec<String>>) -> String {
    if rows.is_empty() {
        return "No data.\r\n".into();
    }
    let mut widths = headers
        .iter()
        .map(|s| s.encode_utf16().count())
        .collect::<Vec<_>>();
    for row in &rows {
        for (width, text) in widths.iter_mut().zip(row) {
            *width = (*width).max(text.encode_utf16().count().clamp(1, MAX_COLUMN_WIDTH));
        }
    }
    let mut out = String::new();
    for (i, header) in headers.iter().enumerate() {
        if i > 0 {
            out.push_str("  ");
        }
        pad(&mut out, header, widths[i], true);
    }
    let lines = widths
        .iter()
        .map(|n| "-".repeat(*n))
        .collect::<Vec<_>>()
        .join("  ");
    let _ = write!(out, "\r\n{lines}\r\n");
    for row in rows {
        for (i, header) in headers.iter().enumerate() {
            if i > 0 {
                out.push_str("  ");
            }
            let text = row
                .get(i)
                .filter(|s| !s.is_empty())
                .map_or("-", String::as_str);
            pad(
                &mut out,
                &clean(text),
                widths[i],
                !matches!(*header, "RouteKey" | "Token" | "Description"),
            );
        }
        out.push_str("\r\n");
    }
    out
}
