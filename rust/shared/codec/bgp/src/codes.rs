//! BGP wire identifiers. AddressFamily maps these values to application IDs.
pub const DEFAULT_PORT: u16 = 179;
pub const VERSION: u8 = 4;
pub const HOLD_TIME_DISABLED: u16 = 0;
pub const AS_TRANS: u16 = 23456;
pub const MARKER: [u8; 16] = [0xff; 16];
pub const TYPE_OFFSET: usize = super::HEADER_LEN - 1;
pub const OPEN_FIXED_LEN: usize = open_field::PARAMETERS - super::HEADER_LEN;

/// Offsets include the BGP header, as in a complete OPEN frame.
pub mod open_field {
    use std::ops::Range;
    pub const VERSION: usize = crate::HEADER_LEN;
    pub const ASN: Range<usize> = VERSION + 1..VERSION + 1 + size_of::<u16>();
    pub const HOLD_TIME: Range<usize> = ASN.end..ASN.end + size_of::<u16>();
    pub const ROUTER_ID: Range<usize> = HOLD_TIME.end..HOLD_TIME.end + size_of::<u32>();
    pub const PARAMETER_LENGTH: usize = ROUTER_ID.end;
    pub const PARAMETERS: usize = PARAMETER_LENGTH + 1;
    pub const EXTENDED_LENGTH: Range<usize> = PARAMETERS + 1..PARAMETERS + 1 + size_of::<u16>();
}

pub const UPDATE_FIXED_LEN: usize = 2 * SECTION_LENGTH_WIDTH;
pub const NOTIFICATION_FIXED_LEN: usize = 2;
pub const REFRESH_FIXED_LEN: usize = AFI_RESERVED_SAFI_LEN;
pub const CAPABILITY_HEADER_LEN: usize = 2;
pub const PARAMETER_HEADER_LEN: usize = 2;
pub const EXTENDED_PARAMETER_HEADER_LEN: usize = 3;
pub const CAPABILITIES_PARAMETER: u8 = 2;
pub const EXTENDED_PARAMETERS: u8 = 255;

pub mod message {
    pub const OPEN: u8 = 1;
    pub const UPDATE: u8 = 2;
    pub const NOTIFICATION: u8 = 3;
    pub const KEEPALIVE: u8 = 4;
    pub const ROUTE_REFRESH: u8 = 5;
}

pub mod error_code {
    pub const HEADER: u8 = 1;
    pub const OPEN: u8 = 2;
    pub const UPDATE: u8 = 3;
    pub const HOLD_EXPIRED: u8 = 4;
    pub const FSM: u8 = 5;
    pub const CEASE: u8 = 6;
    pub const ROUTE_REFRESH: u8 = 7;
}

pub mod capability {
    pub const MULTIPROTOCOL: u8 = 1;
    pub const ROUTE_REFRESH: u8 = 2;
    pub const EXTENDED_NEXT_HOP: u8 = 5;
    pub const EXTENDED_MESSAGE: u8 = 6;
    pub const ROLE: u8 = 9;
    pub const GRACEFUL_RESTART: u8 = 64;
    pub const FOUR_OCTET_ASN: u8 = 65;
    pub const ADD_PATH: u8 = 69;
    pub const ENHANCED_ROUTE_REFRESH: u8 = 70;
    pub const LONG_LIVED_GRACEFUL_RESTART: u8 = 71;
    pub const FQDN: u8 = 73;
    pub const LEGACY_ROUTE_REFRESH: u8 = 128;
    pub const ENHANCED_UNREACHABILITY: u8 = 250;
    pub const AGGREGATION: u8 = 0x80;
    pub const NEXT_HOP_TUPLE_LEN: usize = 6;
    pub const ADD_PATH_TUPLE_LEN: usize = 4;
}

pub mod add_path {
    pub const RECEIVE: u8 = 1;
    pub const SEND: u8 = 2;
    pub const BOTH: u8 = SEND | RECEIVE;
}

pub const ATTR_LENGTH_OFFSET: usize = 2;
pub const AS4_AGGREGATOR_LEN: usize = size_of::<u32>() + crate::IPV4_LEN;
pub const LARGE_COMMUNITY_COMPONENTS: usize = 3;
pub const AFI_LEN: usize = size_of::<u16>();
pub const AFI_RESERVED_SAFI_LEN: usize = AFI_LEN + 2;
pub const SECTION_LENGTH_WIDTH: usize = size_of::<u16>();

pub mod attr {
    pub const ORIGIN: u8 = 1;
    pub const AS_PATH: u8 = 2;
    pub const NEXT_HOP: u8 = 3;
    pub const MED: u8 = 4;
    pub const LOCAL_PREF: u8 = 5;
    pub const ATOMIC_AGGREGATE: u8 = 6;
    pub const AGGREGATOR: u8 = 7;
    pub const COMMUNITIES: u8 = 8;
    pub const ORIGINATOR_ID: u8 = 9;
    pub const CLUSTER_LIST: u8 = 10;
    pub const MP_REACH: u8 = 14;
    pub const MP_UNREACH: u8 = 15;
    pub const EXTENDED_COMMUNITIES: u8 = 16;
    pub const AS4_PATH: u8 = 17;
    pub const AS4_AGGREGATOR: u8 = 18;
    pub const PMSI_TUNNEL: u8 = 22;
    pub const TUNNEL_ENCAP: u8 = 23;
    pub const LINK_STATE: u8 = 29;
    pub const LARGE_COMMUNITIES: u8 = 32;
    pub const OTC: u8 = 35;
    pub const PREFIX_SID: u8 = 40;
}

pub mod attr_flags {
    pub const OPTIONAL: u8 = 0x80;
    pub const TRANSITIVE: u8 = 0x40;
    pub const PARTIAL: u8 = 0x20;
    pub const EXTENDED_LENGTH: u8 = 0x10;
    pub const OPTIONAL_TRANSITIVE: u8 = OPTIONAL | TRANSITIVE;
}

pub mod segment {
    pub const SET: u8 = 1;
    pub const SEQUENCE: u8 = 2;
    pub const CONFED_SEQUENCE: u8 = 3;
    pub const CONFED_SET: u8 = 4;
    pub const HEADER_LEN: usize = 2;
    pub const MAX_ASNS: usize = u8::MAX as usize;
}

pub mod afi {
    pub const IPV4: u16 = 1;
    pub const IPV6: u16 = 2;
    pub const L2VPN: u16 = 25;
    pub const LINK_STATE: u16 = 16388;
    pub const OPAQUE: u16 = 16397;
}

pub mod safi {
    pub const UNICAST: u8 = 1;
    pub const MULTICAST: u8 = 2;
    pub const LABELED_UNICAST: u8 = 4;
    pub const MVPN: u8 = 5;
    pub const ENCAP: u8 = 7;
    pub const VPLS: u8 = 65;
    pub const MDT: u8 = 66;
    pub const EVPN: u8 = 70;
    pub const LINK_STATE: u8 = 71;
    pub const LINK_STATE_VPN: u8 = 72;
    pub const SR_POLICY: u8 = 73;
    pub const UNREACHABILITY: u8 = 81;
    pub const MUP: u8 = 85;
    pub const VPN_UNICAST: u8 = 128;
    pub const VPN_MULTICAST: u8 = 129;
    pub const RTC: u8 = 132;
    pub const FLOWSPEC: u8 = 133;
    pub const VPN_FLOWSPEC: u8 = 134;
    pub const QP: u8 = 241;
}

pub mod role {
    pub const PROVIDER: u8 = 0;
    pub const ROUTE_SERVER: u8 = 1;
    pub const ROUTE_SERVER_CLIENT: u8 = 2;
    pub const CUSTOMER: u8 = 3;
    pub const PEER: u8 = 4;
}
