use super::*;
use bgp::{
    extended_community as ext, prefix_sid as sid, summary, ExtendedCommunity as Ec, TargetKind,
};
use std::{collections::HashMap, net::Ipv6Addr, sync::LazyLock};

pub(super) fn behavior(code: u16) -> String {
    static NAMES: LazyLock<HashMap<u16, String>> = LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../../../../../shared/bgpSrv6EndpointBehaviors.json"
        ))
        .expect("endpoint behavior registry")
    });
    NAMES
        .get(&code)
        .cloned()
        .unwrap_or_else(|| format!("Unknown ({code})"))
}

pub(super) fn prefix_sid(mut bytes: &[u8]) -> Result<Value> {
    let mut names = Vec::new();
    let mut parts = Vec::new();
    let mut services = Vec::new();
    while !bytes.is_empty() {
        let (kind, value) = bgp::read_tlv(&mut bytes)?;
        names.push(format!(
            "{}({})",
            summary::prefix_sid_name(sid::TLV_DEPTH, kind),
            value.len()
        ));
        match (kind, value) {
            (sid::LABEL_INDEX, [_, _, _, a, b, c, d]) => parts.push(format!(
                "Label-Index {}",
                u32::from_be_bytes([*a, *b, *c, *d])
            )),
            (sid::ORIGINATOR_SRGB, [_, _, ranges @ ..]) => {
                let ranges = ranges
                    .as_chunks::<{ sid::SRGB_RANGE_LEN }>()
                    .0
                    .iter()
                    .map(|&[a, b, c, d, e, f]| {
                        format!(
                            "{}+{}",
                            u32::from_be_bytes([0, a, b, c]),
                            u32::from_be_bytes([0, d, e, f])
                        )
                    })
                    .collect::<Vec<_>>();
                parts.push(format!("SRGB {}", ranges.join(",")));
            }
            (sid::SRV6_L2_SERVICE | sid::SRV6_L3_SERVICE | sid::SRV6_VPN, [_, rest @ ..]) => {
                let service = match kind {
                    sid::SRV6_L2_SERVICE => "l2",
                    sid::SRV6_L3_SERVICE => "l3",
                    _ => "vpn",
                };
                let mut rest = rest;
                let mut infos = Vec::new();
                while !rest.is_empty() {
                    let (t, info) = bgp::read_tlv(&mut rest)?;
                    if let (sid::SID_INFO, [_, tail @ ..]) = (t, info) {
                        let Some((addr, [_, a, b, _, ..])) =
                            tail.split_first_chunk::<{ bgp::IPV6_LEN }>()
                        else {
                            anyhow::bail!("truncated SID information")
                        };
                        let ip = Ipv6Addr::from(*addr);
                        let code = u16::from_be_bytes([*a, *b]);
                        let name = behavior(code);
                        parts.push(format!("SRv6 {} {ip} {name}", service.to_uppercase()));
                        infos.push(
                            json!({"sid":ip,"endpointBehavior":code,"endpointBehaviorName":name}),
                        );
                    }
                }
                services.push(json!({"serviceType":service,"sidInfos":infos}));
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        parts = names;
    }
    Ok(json!({"formatted":parts.join(", "),"srv6Services":services}))
}

pub(super) fn community(raw: [u8; ext::LEN]) -> Value {
    let raw_hex = hex::encode(raw);
    let mut kind = "raw";
    let mac = |b: &[u8]| {
        b.iter()
            .map(|x| format!("{x:02x}"))
            .collect::<Vec<_>>()
            .join(":")
    };
    let formatted = match Ec::from(raw) {
        Ec::Target {
            kind: k,
            administrator,
            local,
        } => {
            let name = match k {
                TargetKind::RouteTarget => {
                    kind = "route-target";
                    "RT"
                }
                TargetKind::SiteOfOrigin => {
                    kind = "site-of-origin";
                    "SOO"
                }
                TargetKind::Redirect => "Redirect RT",
            };
            format!("{name} {administrator}:{local}")
        }
        Ec::Color { flags, color } => format!(
            "Color {color} (Flags=0x{flags:04x}, CO={})",
            flags >> ext::COLOR_ONLY_SHIFT
        ),
        Ec::Encapsulation(t) => format!("Encapsulation {} ({t})", summary::tunnel_name(t)),
        Ec::Bandwidth { asn, rate } => format!("Link Bandwidth AS{asn}: {rate} bytes/s"),
        Ec::Marking(dscp) => format!("Traffic Marking DSCP {dscp}"),
        Ec::TrafficRate { id, packets, rate } => format!(
            "Traffic Rate ID {id} · {} {}/s",
            rate.max(0.0),
            if packets { "packets" } else { "bytes" }
        ),
        Ec::Mobility { flags, sequence } => format!(
            "MAC Mobility sequence {sequence}{}",
            if flags & ext::STICKY_MAC != 0 {
                " (Sticky)"
            } else {
                ""
            }
        ),
        Ec::EsImport(b) => format!("ES-Import RT {}", mac(&b)),
        Ec::RouterMac(b) => format!("EVPN Router MAC {}", mac(&b)),
        Ec::Tree { flags, label } => {
            format!("E-Tree Leaf-Indication {} label {label}", flags & ext::LEAF)
        }
        Ec::Esi { flags, label } => format!(
            "ESI Label {label} ({})",
            match flags & ext::ESI_REDUNDANCY_MASK {
                ext::ESI_ALL_ACTIVE => "All-Active".into(),
                ext::ESI_SINGLE_ACTIVE => "Single-Active".into(),
                v => format!("Unknown({v})"),
            }
        ),
        Ec::OriginValidation(state) => format!(
            "Origin Validation State: {}",
            ["Valid", "NotFound", "Invalid"]
                .get(usize::from(state))
                .copied()
                .unwrap_or("Unknown")
        ),
        Ec::Layer2 { flags, mtu } => {
            let names = [
                (ext::CONTROL_WORD, "Control Word"),
                (ext::PRIMARY, "Primary"),
                (ext::BACKUP, "Backup"),
            ]
            .into_iter()
            .filter_map(|(mask, name)| (flags & mask != 0).then_some(name))
            .collect::<Vec<_>>();
            format!(
                "EVPN Layer 2 Attributes MTU {mtu}{}",
                if names.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", names.join(", "))
                }
            )
        }
        Ec::Unknown => format!("unknown({}|{}) 0x{raw_hex}", raw[0], raw[1]),
    };
    json!({"type":raw[0],"subType":raw[1],"rawHex":raw_hex,"formatted":formatted,"kind":kind})
}
