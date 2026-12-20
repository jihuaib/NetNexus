use crate::Node;
use anyhow::Result;
use netnexus_bgp_codec::{
    extended_community as ext, mpls, Administrator, ExtendedCommunity, TargetKind,
};
use serde_json::Value;
use std::ops::Range;

// After the type and subtype, a two-byte field often precedes a four-byte
// value. EVPN also uses a single flags byte or the entire value for a MAC.
const FIRST_WORD: Range<usize> = ext::HEADER_LEN..ext::HEADER_LEN + size_of::<u16>();
const LAST_FOUR: Range<usize> = FIRST_WORD.end..ext::LEN;
const LAST_WORD: Range<usize> = ext::LEN - size_of::<u16>()..ext::LEN;
const LAST_OCTET: Range<usize> = ext::LEN - 1..ext::LEN;
const FLAGS: Range<usize> = ext::HEADER_LEN..ext::HEADER_LEN + 1;
const MAC: Range<usize> = ext::HEADER_LEN..ext::LEN;
const MTU: Range<usize> = FIRST_WORD.end..LAST_WORD.start;

const MIN_RATE: f32 = 0.0;

pub(super) use netnexus_bgp_codec::summary::{
    standard_community as standard, tunnel_name as tunnel,
};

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

pub(super) fn extended(node: &mut Node, raw: &[u8; ext::LEN]) -> Result<()> {
    use ExtendedCommunity::*;
    node.add("Type", 0, 1, format!("0x{:02x}", raw[0]))?;
    node.add("Sub-Type", 1, 1, format!("0x{:02x}", raw[1]))?;
    node.raw("Value", ext::HEADER_LEN, &raw[ext::HEADER_LEN..])?;
    node.add("Transitive", 0, 1, yes(raw[0] & ext::NON_TRANSITIVE == 0))?;
    let text = match ExtendedCommunity::from(*raw) {
        Target {
            administrator,
            local,
            kind,
        } => {
            let (label, len, value) = match administrator {
                Administrator::As2(n) => ("AS2", size_of::<u16>(), Value::from(n)),
                Administrator::As4(n) => ("AS4", size_of::<u32>(), Value::from(n)),
                Administrator::Ip(ip) => (
                    "IPv4",
                    netnexus_bgp_codec::IPV4_LEN,
                    Value::from(ip.to_string()),
                ),
            };
            node.add("Global Administrator", ext::HEADER_LEN, len, value)?;
            node.add(
                "Local Administrator",
                ext::HEADER_LEN + len,
                ext::VALUE_LEN - len,
                local,
            )?;
            node.add("Administrator Type", 0, 1, label)?;
            let label = match kind {
                TargetKind::RouteTarget => "RT",
                TargetKind::SiteOfOrigin => "SOO",
                TargetKind::Redirect => "Redirect RT",
            };
            format!("{label} {administrator}:{local}")
        }
        Color { flags, color } => {
            node.field("Flags", FIRST_WORD, flags)?;
            node.field("Color", LAST_FOUR, color)?;
            node.field(
                "Color-Only Type (CO)",
                FLAGS,
                flags >> ext::COLOR_ONLY_SHIFT,
            )?;
            format!(
                "Color {color} (Flags=0x{flags:04x}, CO={})",
                flags >> ext::COLOR_ONLY_SHIFT
            )
        }
        Bandwidth { asn, rate } => {
            node.field("Global Administrator", FIRST_WORD, asn)?;
            node.field("Bandwidth (bytes/s)", LAST_FOUR, rate)?;
            if rate.is_finite() && rate >= MIN_RATE {
                node.field(
                    "Bandwidth (bits/s)",
                    LAST_FOUR,
                    f64::from(rate) * f64::from(u8::BITS),
                )?;
            } else {
                node.field(
                    "Diagnostic",
                    LAST_FOUR,
                    "Link Bandwidth must be a finite non-negative value",
                )?;
            }
            format!("Link Bandwidth AS{asn}: {rate} bytes/s")
        }
        TrafficRate { id, packets, rate } => {
            let unit = if packets { "packets/s" } else { "bytes/s" };
            let display = if rate.is_finite() {
                rate.max(MIN_RATE)
            } else {
                rate
            };
            node.field("Traffic Rate ID", FIRST_WORD, id)?;
            node.field(format!("Traffic Rate ({unit})"), LAST_FOUR, display)?;
            if !rate.is_finite() {
                node.field(
                    "Diagnostic",
                    LAST_FOUR,
                    "Traffic Rate must be a finite value",
                )?;
            } else if rate < MIN_RATE {
                node.field(
                    "Diagnostic",
                    LAST_FOUR,
                    "Negative Traffic Rate interpreted as zero",
                )?;
            }
            format!("Traffic Rate ID {id} · {display} {unit}")
        }
        Marking(dscp) => {
            node.field("DSCP", LAST_OCTET, dscp)?;
            format!("Traffic Marking DSCP {dscp}")
        }
        Encapsulation(kind) => {
            node.field("Tunnel Type", LAST_WORD, kind)?;
            node.field("Tunnel Type Name", LAST_WORD, tunnel(kind))?;
            format!("Encapsulation {} ({kind})", tunnel(kind))
        }
        OriginValidation(state) => {
            let name = ["Valid", "NotFound", "Invalid"]
                .get(usize::from(state))
                .unwrap_or(&"Unknown");
            node.field("Validation State", LAST_OCTET, state)?;
            node.field("Validation State Name", LAST_OCTET, *name)?;
            format!("Origin Validation State: {name}")
        }
        Mobility { flags, sequence } => {
            node.field("Flags", FLAGS, flags)?;
            node.field("Sticky MAC", FLAGS, yes(flags & ext::STICKY_MAC != 0))?;
            node.field("Sequence Number", LAST_FOUR, sequence)?;
            format!(
                "MAC Mobility sequence {sequence}{}",
                if flags & ext::STICKY_MAC != 0 {
                    " (Sticky)"
                } else {
                    ""
                }
            )
        }
        Esi { flags, label } => {
            let mode = match flags & ext::ESI_REDUNDANCY_MASK {
                ext::ESI_ALL_ACTIVE => "All-Active",
                ext::ESI_SINGLE_ACTIVE => "Single-Active",
                _ => "Unknown",
            };
            node.field("Flags", FLAGS, flags)?;
            node.field("Redundancy Mode", FLAGS, mode)?;
            node.add(
                "MPLS Label",
                ext::LEN - mpls::LABEL_LEN,
                mpls::LABEL_LEN,
                label,
            )?;
            format!("ESI Label {label} ({mode})")
        }
        EsImport(bytes) => {
            let address = mac(&bytes);
            node.field("ES-Import Route Target", MAC, address.clone())?;
            format!("ES-Import RT {address}")
        }
        RouterMac(bytes) => {
            let address = mac(&bytes);
            node.field("Router's MAC", MAC, address.clone())?;
            format!("EVPN Router MAC {address}")
        }
        Layer2 { flags, mtu } => {
            let mut names = Vec::new();
            node.field("Flags", FIRST_WORD, flags)?;
            for (mask, key, name) in [
                (ext::CONTROL_WORD, "C", "Control Word"),
                (ext::PRIMARY, "P", "Primary"),
                (ext::BACKUP, "B", "Backup"),
            ] {
                node.field(name, FIRST_WORD, yes(flags & mask != 0))?;
                if flags & mask != 0 {
                    names.push(key);
                }
            }
            node.field("MTU", MTU, mtu)?;
            let modes = if names.is_empty() {
                String::new()
            } else {
                format!(" ({})", names.join(", "))
            };
            format!("EVPN Layer 2 Attributes MTU {mtu}{modes}")
        }
        Tree { flags, label } => {
            node.field("Flags", FLAGS, flags)?;
            node.field("Leaf", FLAGS, yes(flags & ext::LEAF != 0))?;
            node.add(
                "MPLS Label",
                ext::LEN - mpls::LABEL_LEN,
                mpls::LABEL_LEN,
                label,
            )?;
            format!("E-Tree Leaf-Indication {} label {label}", flags & ext::LEAF)
        }
        Unknown => format!("unknown({}|{}) 0x{}", raw[0], raw[1], hex::encode(raw)),
    };
    node.value = text.into();
    Ok(())
}
