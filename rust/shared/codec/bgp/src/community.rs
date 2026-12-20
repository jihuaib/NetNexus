//! Standard and extended communities. Keep the extended type
//! and subtype together; EVPN and FlowSpec reuse VPN subtype numbers.
use netnexus_wire::network::ethernet::MAC_LEN;
use std::net::Ipv4Addr;

/// Well-known standard community values.
pub mod well_known {
    pub const GRACEFUL_SHUTDOWN: u32 = 0xffff_0000;
    pub const ACCEPT_OWN: u32 = 0xffff_0001;
    pub const ROUTE_FILTER_TRANSLATED_V4: u32 = 0xffff_0002;
    pub const ROUTE_FILTER_V4: u32 = 0xffff_0003;
    pub const ROUTE_FILTER_TRANSLATED_V6: u32 = 0xffff_0004;
    pub const ROUTE_FILTER_V6: u32 = 0xffff_0005;
    pub const LLGR_STALE: u32 = 0xffff_0006;
    pub const NO_LLGR: u32 = 0xffff_0007;
    pub const ACCEPT_OWN_NEXTHOP: u32 = 0xffff_0008;
    pub const STANDBY_PE: u32 = 0xffff_0009;
    pub const DOWNGRADE: u32 = 0xffff_000a;
    pub const BLACKHOLE: u32 = 0xffff_029a;
    pub const NO_EXPORT: u32 = 0xffff_ff01;
    pub const NO_ADVERTISE: u32 = 0xffff_ff02;
    pub const NO_EXPORT_SUBCONFED: u32 = 0xffff_ff03;
    pub const NOPEER: u32 = 0xffff_ff04;
}

/// Type octets and subtypes are separate registries. In particular, the
/// EVPN and FlowSpec subtypes overlap the route-target subtypes.
pub mod extended {
    pub const AS2: u8 = 0;
    pub const IPV4: u8 = 1;
    pub const AS4: u8 = 2;
    pub const OPAQUE: u8 = 3;
    pub const EVPN: u8 = 6;
    pub const NON_TRANSITIVE: u8 = 0x40;
    pub const NON_TRANSITIVE_AS2: u8 = NON_TRANSITIVE | AS2;
    pub const NON_TRANSITIVE_OPAQUE: u8 = NON_TRANSITIVE | OPAQUE;
    pub const EXPERIMENTAL: u8 = 0x80;
    pub const EXPERIMENTAL_AS4: u8 = EXPERIMENTAL | AS4;

    pub const ROUTE_TARGET: u8 = 2;
    pub const SITE_OF_ORIGIN: u8 = 3;
    pub const BANDWIDTH: u8 = 4;
    pub const COLOR: u8 = 11;
    pub const ENCAPSULATION: u8 = 12;
    pub const ORIGIN_VALIDATION: u8 = 0;
    pub const MAC_MOBILITY: u8 = 0;
    pub const ESI_LABEL: u8 = 1;
    pub const ES_IMPORT: u8 = 2;
    pub const ROUTER_MAC: u8 = 3;
    pub const LAYER_2: u8 = 4;
    pub const E_TREE: u8 = 5;
    pub const TRAFFIC_RATE_BYTES: u8 = 6;
    pub const REDIRECT: u8 = 8;
    pub const TRAFFIC_MARKING: u8 = 9;
    pub const TRAFFIC_RATE_PACKETS: u8 = 12;

    pub const DSCP_MASK: u8 = 0x3f;
    pub const COLOR_ONLY_SHIFT: u32 = 14;
    pub const STICKY_MAC: u8 = 0x01;
    pub const ESI_REDUNDANCY_MASK: u8 = 0x03;
    pub const ESI_ALL_ACTIVE: u8 = 0;
    pub const ESI_SINGLE_ACTIVE: u8 = 1;
    pub const LEAF: u8 = 0x01;
    pub const CONTROL_WORD: u16 = 0x04;
    pub const PRIMARY: u16 = 0x02;
    pub const BACKUP: u16 = 0x01;
    pub const LEN: usize = 8;
    pub const HEADER_LEN: usize = 2;
    pub const VALUE_LEN: usize = LEN - HEADER_LEN;
}

#[derive(Clone, Copy, Debug)]
pub enum Administrator {
    As2(u16),
    As4(u32),
    Ip(Ipv4Addr),
}

#[derive(Clone, Copy, Debug)]
pub enum TargetKind {
    RouteTarget,
    SiteOfOrigin,
    Redirect,
}

#[derive(Clone, Copy, Debug)]
pub enum ExtendedCommunity {
    Target {
        administrator: Administrator,
        local: u32,
        kind: TargetKind,
    },
    Bandwidth {
        asn: u16,
        rate: f32,
    },
    Color {
        flags: u16,
        color: u32,
    },
    Encapsulation(u16),
    OriginValidation(u8),
    Mobility {
        flags: u8,
        sequence: u32,
    },
    Esi {
        flags: u8,
        label: u32,
    },
    EsImport([u8; MAC_LEN]),
    RouterMac([u8; MAC_LEN]),
    Layer2 {
        flags: u16,
        mtu: u16,
    },
    Tree {
        flags: u8,
        label: u32,
    },
    TrafficRate {
        id: u16,
        packets: bool,
        rate: f32,
    },
    Marking(u8),
    Unknown,
}

impl From<[u8; extended::LEN]> for ExtendedCommunity {
    fn from([ty, code, a, b, c, d, e, f]: [u8; extended::LEN]) -> Self {
        use extended as ext;
        let short = u16::from_be_bytes([a, b]);
        let long = u32::from_be_bytes([c, d, e, f]);
        let label = (long >> crate::mpls::LABEL_SHIFT) & crate::mpls::MAX_LABEL;
        let last = u16::from_be_bytes([e, f]);
        match (ty, code) {
            (ext::AS2..=ext::AS4, ext::ROUTE_TARGET | ext::SITE_OF_ORIGIN)
            | (ext::EXPERIMENTAL..=ext::EXPERIMENTAL_AS4, ext::REDIRECT) => {
                let (administrator, local) = match ty & !ext::EXPERIMENTAL {
                    ext::AS2 => (Administrator::As2(short), long),
                    ext::IPV4 => (
                        Administrator::Ip(Ipv4Addr::new(a, b, c, d)),
                        u32::from(last),
                    ),
                    _ => (
                        Administrator::As4(u32::from_be_bytes([a, b, c, d])),
                        u32::from(last),
                    ),
                };
                let kind = match code {
                    ext::ROUTE_TARGET => TargetKind::RouteTarget,
                    ext::SITE_OF_ORIGIN => TargetKind::SiteOfOrigin,
                    _ => TargetKind::Redirect,
                };
                Self::Target {
                    administrator,
                    local,
                    kind,
                }
            }
            (ext::AS2 | ext::NON_TRANSITIVE_AS2, ext::BANDWIDTH) => Self::Bandwidth {
                asn: short,
                rate: f32::from_bits(long),
            },
            (ext::OPAQUE, ext::COLOR) => Self::Color {
                flags: short,
                color: long,
            },
            (ext::OPAQUE | ext::NON_TRANSITIVE_OPAQUE, ext::ENCAPSULATION) => {
                Self::Encapsulation(last)
            }
            (ext::NON_TRANSITIVE_OPAQUE, ext::ORIGIN_VALIDATION) => Self::OriginValidation(f),
            (ext::EVPN, ext::MAC_MOBILITY) => Self::Mobility {
                flags: a,
                sequence: long,
            },
            (ext::EVPN, ext::ESI_LABEL) => Self::Esi { flags: a, label },
            (ext::EVPN, ext::ES_IMPORT) => Self::EsImport([a, b, c, d, e, f]),
            (ext::EVPN, ext::ROUTER_MAC) => Self::RouterMac([a, b, c, d, e, f]),
            (ext::EVPN, ext::LAYER_2) => Self::Layer2 {
                flags: short,
                mtu: u16::from_be_bytes([c, d]),
            },
            (ext::EVPN, ext::E_TREE) => Self::Tree { flags: a, label },
            (ext::EXPERIMENTAL, ext::TRAFFIC_RATE_BYTES | ext::TRAFFIC_RATE_PACKETS) => {
                Self::TrafficRate {
                    id: short,
                    packets: code == ext::TRAFFIC_RATE_PACKETS,
                    rate: f32::from_bits(long),
                }
            }
            (ext::EXPERIMENTAL, ext::TRAFFIC_MARKING) => Self::Marking(f & ext::DSCP_MASK),
            _ => Self::Unknown,
        }
    }
}

impl std::fmt::Display for Administrator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::As2(value) => value.fmt(f),
            Self::As4(value) => value.fmt(f),
            Self::Ip(value) => value.fmt(f),
        }
    }
}
