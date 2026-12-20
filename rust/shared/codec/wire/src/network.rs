//! Byte ranges are relative to the beginning of each wire header. Packet
//! inspection and the TCP-AO calculator must agree on the same byte layout.
pub mod ethernet {
    use std::ops::Range;

    pub const MAC_LEN: usize = 6;
    pub const DESTINATION: Range<usize> = 0..MAC_LEN;
    pub const SOURCE: Range<usize> = DESTINATION.end..DESTINATION.end + MAC_LEN;
    pub const TYPE: Range<usize> = SOURCE.end..SOURCE.end + size_of::<u16>();
    pub const HEADER_LEN: usize = TYPE.end;

    pub const IPV4: u16 = 0x0800;
    pub const IPV6: u16 = 0x86dd;
    pub const ARP: u16 = 0x0806;
    pub const VLAN: u16 = 0x8100;
    pub const MPLS: u16 = 0x8847;
    pub const PPPOE_DISCOVERY: u16 = 0x8863;
    pub const PPPOE_SESSION: u16 = 0x8864;
    pub const LLDP: u16 = 0x88cc;
}

pub mod ip {
    pub const HOP_BY_HOP: u8 = 0;
    pub const ICMP: u8 = 1;
    pub const IGMP: u8 = 2;
    pub const TCP: u8 = 6;
    pub const UDP: u8 = 17;
    pub const ROUTING: u8 = 43;
    pub const FRAGMENT: u8 = 44;
    pub const AUTHENTICATION: u8 = 51;
    pub const ICMPV6: u8 = 58;
    pub const DESTINATION_OPTIONS: u8 = 60;
    pub const MOBILITY: u8 = 135;
    pub const HIP: u8 = 139;
    pub const SHIM6: u8 = 140;

    pub const VERSION_SHIFT: u32 = 4;

    pub fn version(first_octet: u8) -> u8 {
        first_octet >> VERSION_SHIFT
    }
}

pub mod ipv4 {
    use std::ops::Range;

    pub const VERSION: u8 = 4;
    pub const VERSION_IHL: Range<usize> = 0..1;
    pub const SERVICE: Range<usize> = 1..2;
    pub const TOTAL_LENGTH: Range<usize> = 2..4;
    pub const IDENTIFICATION: Range<usize> = 4..6;
    pub const FLAGS_FRAGMENT: Range<usize> = 6..8;
    pub const TTL: Range<usize> = 8..9;
    pub const PROTOCOL: Range<usize> = 9..10;
    pub const CHECKSUM: Range<usize> = 10..12;
    pub const SOURCE: Range<usize> = 12..16;
    pub const DESTINATION: Range<usize> = 16..20;
    pub const ADDRESSES: Range<usize> = SOURCE.start..DESTINATION.end;
    pub const MIN_HEADER_LEN: usize = DESTINATION.end;
    pub const FRAGMENT_OFFSET_MASK: usize = 0x1fff;
    const IHL_MASK: u8 = 0x0f;

    pub fn header_len(version_ihl: u8) -> usize {
        usize::from(version_ihl & IHL_MASK) * size_of::<u32>()
    }
}

pub mod ipv6 {
    use std::ops::Range;

    pub const VERSION: u8 = 6;
    pub const VERSION_FIELD: Range<usize> = 0..1;
    pub const TRAFFIC_CLASS: Range<usize> = 0..2;
    pub const FLOW_LABEL: Range<usize> = 1..4;
    pub const PAYLOAD_LENGTH: Range<usize> = 4..6;
    pub const NEXT_HEADER: Range<usize> = 6..7;
    pub const HOP_LIMIT: Range<usize> = 7..8;
    pub const SOURCE: Range<usize> = 8..24;
    pub const DESTINATION: Range<usize> = 24..40;
    pub const ADDRESSES: Range<usize> = SOURCE.start..DESTINATION.end;
    pub const HEADER_LEN: usize = DESTINATION.end;
    pub const FLOW_LABEL_BITS: u32 = 20;
    pub const FLOW_LABEL_MASK: u32 = (1 << FLOW_LABEL_BITS) - 1;
    pub const TRAFFIC_CLASS_MASK: u32 = u8::MAX as u32;
    pub const EXTENSION_PREFIX_LEN: usize = 2;
    pub const EXTENSION_LENGTH_OFFSET: usize = 1;
    pub const FRAGMENT_HEADER_LEN: usize = 8;
    pub const EXTENSION_UNIT_BYTES: usize = 8;
    pub const AH_EXCLUDED_WORDS: usize = 2;
}

pub mod ports {
    use std::ops::Range;

    pub const SOURCE: Range<usize> = 0..2;
    pub const DESTINATION: Range<usize> = 2..4;
    pub const BOTH: Range<usize> = SOURCE.start..DESTINATION.end;
}

pub mod udp {
    use std::ops::Range;

    pub const LENGTH: Range<usize> = 4..6;
    pub const CHECKSUM: Range<usize> = 6..8;
    pub const HEADER_LEN: usize = CHECKSUM.end;
}

pub mod tcp {
    use std::ops::Range;

    pub const SEQUENCE: Range<usize> = 4..8;
    pub const ACKNOWLEDGEMENT: Range<usize> = 8..12;
    pub const OFFSET_FLAGS: Range<usize> = 12..14;
    pub const WINDOW: Range<usize> = 14..16;
    pub const CHECKSUM: Range<usize> = 16..18;
    pub const URGENT_POINTER: Range<usize> = 18..20;
    pub const MIN_HEADER_LEN: usize = URGENT_POINTER.end;
    const DATA_OFFSET_SHIFT: u32 = 4;
    pub const OPTION_END: u8 = 0;
    pub const OPTION_NOP: u8 = 1;
    pub const OPTION_AUTHENTICATION: u8 = 29;
    pub const OPTION_LENGTH_OFFSET: usize = 1;
    pub const OPTION_HEADER_LEN: usize = 2;
    pub const AUTH_OPTION_HEADER_LEN: usize = 4;

    pub fn header_len(offset_octet: u8) -> usize {
        usize::from(offset_octet >> DATA_OFFSET_SHIFT) * size_of::<u32>()
    }
}
