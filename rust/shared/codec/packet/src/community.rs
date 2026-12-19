use crate::Node;
use anyhow::Result;
use netnexus_bgp_codec::{Administrator, ExtendedCommunity, TargetKind};
use serde_json::Value;

pub(super) fn tunnel(kind: u16) -> &'static str {
    [
        "Reserved",
        "L2TPv3 over IP",
        "GRE",
        "Transmit tunnel endpoint",
        "IPsec in Tunnel-mode",
        "IP in IP tunnel with IPsec Transport Mode",
        "MPLS-in-IP tunnel with IPsec Transport Mode",
        "IP in IP",
        "VXLAN",
        "NVGRE",
        "MPLS",
        "MPLS in GRE",
        "VXLAN GPE",
        "MPLS in UDP",
        "IPv6 Tunnel",
        "SR Policy",
        "Bare",
        "SR Tunnel",
        "Cloud Security",
        "Geneve",
        "Any-Encapsulation",
        "GTP",
        "Dynamic Path Selection",
        "Originating PE",
        "Dynamic Path Selection Policy",
        "SDWAN-Hybrid",
        "X-over-UDP",
        "Distributed Etherlink Switch",
        "ESP-Protected-Payload",
    ]
    .get(usize::from(kind))
    .unwrap_or(&"Unknown")
}

pub(super) fn standard(value: u32) -> Option<&'static str> {
    Some(match value {
        0xffff0000 => "GRACEFUL_SHUTDOWN",
        0xffff0001 => "ACCEPT_OWN",
        0xffff0002 => "ROUTE_FILTER_TRANSLATED_v4",
        0xffff0003 => "ROUTE_FILTER_v4",
        0xffff0004 => "ROUTE_FILTER_TRANSLATED_v6",
        0xffff0005 => "ROUTE_FILTER_v6",
        0xffff0006 => "LLGR_STALE",
        0xffff0007 => "NO_LLGR",
        0xffff0008 => "ACCEPT_OWN_NEXTHOP",
        0xffff0009 => "STANDBY_PE",
        0xffff000a => "DOWNGRADE",
        0xffff029a => "BLACKHOLE",
        0xffffff01 => "NO_EXPORT",
        0xffffff02 => "NO_ADVERTISE",
        0xffffff03 => "NO_EXPORT_SUBCONFED",
        0xffffff04 => "NOPEER",
        _ => return None,
    })
}

fn yes(value: bool) -> &'static str {
    if value {
        "Yes"
    } else {
        "No"
    }
}

fn mac(value: &[u8]) -> String {
    value
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

pub(super) fn extended(node: &mut Node, raw: &[u8; 8]) -> Result<()> {
    use ExtendedCommunity::*;
    node.add("Type", 0, 1, format!("0x{:02x}", raw[0]))?;
    node.add("Sub-Type", 1, 1, format!("0x{:02x}", raw[1]))?;
    node.raw("Value", 2, &raw[2..])?;
    node.add("Transitive", 0, 1, yes(raw[0] & 0x40 == 0))?;
    let text = match ExtendedCommunity::from(*raw) {
        Target {
            administrator,
            local,
            kind,
        } => {
            let (label, len, value) = match administrator {
                Administrator::As2(n) => ("AS2", 2, Value::from(n)),
                Administrator::As4(n) => ("AS4", 4, Value::from(n)),
                Administrator::Ip(ip) => ("IPv4", 4, Value::from(ip.to_string())),
            };
            node.add("Global Administrator", 2, len, value)?;
            node.add("Local Administrator", 2 + len, 6 - len, local)?;
            node.add("Administrator Type", 0, 1, label)?;
            let label = match kind {
                TargetKind::RouteTarget => "RT",
                TargetKind::SiteOfOrigin => "SOO",
                TargetKind::Redirect => "Redirect RT",
            };
            format!("{label} {administrator}:{local}")
        }
        Color { flags, color } => {
            node.add("Flags", 2, 2, flags)?;
            node.add("Color", 4, 4, color)?;
            node.add("Color-Only Type (CO)", 2, 1, flags >> 14)?;
            format!("Color {color} (Flags=0x{flags:04x}, CO={})", flags >> 14)
        }
        Bandwidth { asn, rate } => {
            node.add("Global Administrator", 2, 2, asn)?;
            node.add("Bandwidth (bytes/s)", 4, 4, rate)?;
            if rate.is_finite() && rate >= 0.0 {
                node.add("Bandwidth (bits/s)", 4, 4, f64::from(rate) * 8.0)?;
            } else {
                node.add(
                    "Diagnostic",
                    4,
                    4,
                    "Link Bandwidth must be a finite non-negative value",
                )?;
            }
            format!("Link Bandwidth AS{asn}: {rate} bytes/s")
        }
        TrafficRate { id, packets, rate } => {
            let unit = if packets { "packets/s" } else { "bytes/s" };
            let display = if rate.is_finite() {
                rate.max(0.0)
            } else {
                rate
            };
            node.add("Traffic Rate ID", 2, 2, id)?;
            node.add(format!("Traffic Rate ({unit})"), 4, 4, display)?;
            if !rate.is_finite() {
                node.add("Diagnostic", 4, 4, "Traffic Rate must be a finite value")?;
            } else if rate < 0.0 {
                node.add(
                    "Diagnostic",
                    4,
                    4,
                    "Negative Traffic Rate interpreted as zero",
                )?;
            }
            format!("Traffic Rate ID {id} · {display} {unit}")
        }
        Marking(dscp) => {
            node.add("DSCP", 7, 1, dscp)?;
            format!("Traffic Marking DSCP {dscp}")
        }
        Encapsulation(kind) => {
            node.add("Tunnel Type", 6, 2, kind)?;
            node.add("Tunnel Type Name", 6, 2, tunnel(kind))?;
            format!("Encapsulation {} ({kind})", tunnel(kind))
        }
        OriginValidation(state) => {
            let name = ["Valid", "NotFound", "Invalid"]
                .get(usize::from(state))
                .unwrap_or(&"Unknown");
            node.add("Validation State", 7, 1, state)?;
            node.add("Validation State Name", 7, 1, *name)?;
            format!("Origin Validation State: {name}")
        }
        Mobility { flags, sequence } => {
            node.add("Flags", 2, 1, flags)?;
            node.add("Sticky MAC", 2, 1, yes(flags & 1 != 0))?;
            node.add("Sequence Number", 4, 4, sequence)?;
            format!(
                "MAC Mobility sequence {sequence}{}",
                if flags & 1 != 0 { " (Sticky)" } else { "" }
            )
        }
        Esi { flags, label } => {
            let mode = match flags & 3 {
                0 => "All-Active",
                1 => "Single-Active",
                _ => "Unknown",
            };
            node.add("Flags", 2, 1, flags)?;
            node.add("Redundancy Mode", 2, 1, mode)?;
            node.add("MPLS Label", 5, 3, label)?;
            format!("ESI Label {label} ({mode})")
        }
        EsImport(bytes) => {
            let address = mac(&bytes);
            node.add("ES-Import Route Target", 2, 6, address.clone())?;
            format!("ES-Import RT {address}")
        }
        RouterMac(bytes) => {
            let address = mac(&bytes);
            node.add("Router's MAC", 2, 6, address.clone())?;
            format!("EVPN Router MAC {address}")
        }
        Layer2 { flags, mtu } => {
            let mut names = Vec::new();
            node.add("Flags", 2, 2, flags)?;
            for (mask, key, name) in [
                (4, "C", "Control Word"),
                (2, "P", "Primary"),
                (1, "B", "Backup"),
            ] {
                node.add(name, 2, 2, yes(flags & mask != 0))?;
                if flags & mask != 0 {
                    names.push(key);
                }
            }
            node.add("MTU", 4, 2, mtu)?;
            let modes = if names.is_empty() {
                String::new()
            } else {
                format!(" ({})", names.join(", "))
            };
            format!("EVPN Layer 2 Attributes MTU {mtu}{modes}")
        }
        Tree { flags, label } => {
            node.add("Flags", 2, 1, flags)?;
            node.add("Leaf", 2, 1, yes(flags & 1 != 0))?;
            node.add("MPLS Label", 5, 3, label)?;
            format!("E-Tree Leaf-Indication {} label {label}", flags & 1)
        }
        Unknown => format!("unknown({}|{}) 0x{}", raw[0], raw[1], hex::encode(raw)),
    };
    node.value = text.into();
    Ok(())
}
