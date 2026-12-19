//! Typed interpretation of an eight-octet extended community. Keep full type
//! and subtype together; EVPN and FlowSpec reuse VPN subtype numbers.
use std::net::Ipv4Addr;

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
    EsImport([u8; 6]),
    RouterMac([u8; 6]),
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

impl From<[u8; 8]> for ExtendedCommunity {
    fn from([ty, code, a, b, c, d, e, f]: [u8; 8]) -> Self {
        let short = u16::from_be_bytes([a, b]);
        let long = u32::from_be_bytes([c, d, e, f]);
        let label = (long & 0xffffff) >> 4;
        let last = u16::from_be_bytes([e, f]);
        match (ty, code) {
            (0..=2, 2 | 3) | (0x80..=0x82, 8) => {
                let (administrator, local) = match ty & 0x7f {
                    0 => (Administrator::As2(short), long),
                    1 => (
                        Administrator::Ip(Ipv4Addr::new(a, b, c, d)),
                        u32::from(last),
                    ),
                    _ => (
                        Administrator::As4(u32::from_be_bytes([a, b, c, d])),
                        u32::from(last),
                    ),
                };
                let kind = match code {
                    2 => TargetKind::RouteTarget,
                    3 => TargetKind::SiteOfOrigin,
                    _ => TargetKind::Redirect,
                };
                Self::Target {
                    administrator,
                    local,
                    kind,
                }
            }
            (0 | 0x40, 4) => Self::Bandwidth {
                asn: short,
                rate: f32::from_bits(long),
            },
            (3, 11) => Self::Color {
                flags: short,
                color: long,
            },
            (3 | 0x43, 12) => Self::Encapsulation(last),
            (0x43, 0) => Self::OriginValidation(f),
            (6, 0) => Self::Mobility {
                flags: a,
                sequence: long,
            },
            (6, 1) => Self::Esi { flags: a, label },
            (6, 2) => Self::EsImport([a, b, c, d, e, f]),
            (6, 3) => Self::RouterMac([a, b, c, d, e, f]),
            (6, 4) => Self::Layer2 {
                flags: short,
                mtu: u16::from_be_bytes([c, d]),
            },
            (6, 5) => Self::Tree { flags: a, label },
            (0x80, 6 | 12) => Self::TrafficRate {
                id: short,
                packets: code == 12,
                rate: f32::from_bits(long),
            },
            (0x80, 9) => Self::Marking(f & 0x3f),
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
