use netnexus_bgp_codec::AddressFamily;
use serde_json::Value;
use std::fmt::Write;

const RIBS: &[&str] = &[
    "pre-adj-rib-in",
    "adj-rib-in",
    "as-path",
    "adj-rib-out",
    "post-adj-rib-out",
];

pub(super) fn af_id(keyword: &str) -> Result<u8, String> {
    let name = keyword.replace('-', "_");
    (1..=u8::MAX)
        .map_while(AddressFamily::from_app_id)
        .find(|af| af.name().eq_ignore_ascii_case(&name))
        .map(AddressFamily::app_id)
        .ok_or_else(|| format!("af {keyword}不支持"))
}

pub(super) fn rib_id(keyword: &str) -> Result<usize, String> {
    RIBS.iter()
        .position(|k| k.eq_ignore_ascii_case(keyword))
        .map(|i| i + 1)
        .ok_or_else(|| format!("rib必须是{}", RIBS.join("|")))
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
        1 => "IPv4",
        2 => "IPv6",
        25 => "L2VPN",
        16388 => "BGP-LS",
        16397 => "Opaque",
        _ => return unknown(),
    };
    let suffix = match safi {
        1 => "Unicast",
        2 => "Multicast",
        4 => "Labeled Unicast",
        5 => "MVPN",
        7 => "Encap",
        65 => "VPLS",
        66 => "MDT",
        70 => "EVPN",
        71 if afi == 16388 => return "BGP-LS".into(),
        72 if afi == 16388 => return "BGP-LS-VPN".into(),
        71 => "BGP-LS",
        72 => "BGP-LS-VPN",
        73 => "SR Policy",
        81 => "Unreachability",
        85 => "MUP",
        128 if afi == 1 => return "VPNV4".into(),
        128 if afi == 2 => return "VPNV6".into(),
        128 => "VPN",
        129 => "VPN Multicast",
        132 => "Route Target Constraints (RTC)",
        133 => "FlowSpec",
        134 => "VPN FlowSpec",
        241 if afi == 16397 => "Key-Value",
        241 => "QP",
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
        .and_then(|i| RIBS.get(i))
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
    let index = match flags.map(|f| f & 0x50) {
        Some(0) => 0,
        Some(0x10) => 3,
        Some(0x50) => 4,
        None if row["ribDirection"] == "rib-out" => 3,
        _ => 1,
    };
    RIBS[index].into()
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
        let limit = if width > 3 { width - 3 } else { width };
        let mut used = 0;
        for c in text.chars() {
            if used + c.len_utf16() > limit {
                break;
            }
            used += c.len_utf16();
            out.push(c);
        }
        out.extend(std::iter::repeat_n(' ', limit - used));
        if width > 3 {
            out.push_str("...");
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
            *width = (*width).max(text.encode_utf16().count().clamp(1, 80));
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
