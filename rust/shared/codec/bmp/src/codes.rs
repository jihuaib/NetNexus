//! BMP common and per-peer headers and draft-specific TLV identifiers.
pub const DEFAULT_PORT: u16 = 1790;
pub const V3: u8 = 3;
pub const V4: u8 = 4;
pub const TYPE_OFFSET: usize = super::HEADER_LEN - 1;
pub const PEER_HEADER_LEN: usize = peer_field::MICROSECONDS.end;
pub const ADDRESS_LEN: usize = 16;
pub const IPV4_PADDING_LEN: usize = ADDRESS_LEN - size_of::<u32>();
pub const PATH_STATUS_LEN: usize = size_of::<u32>();
pub const PATH_REASON_LEN: usize = size_of::<u16>();
pub const ENTERPRISE_FLAG: u16 = 0x8000;
pub const GROUP_FLAG: u16 = 0x8000;

/// Ranges are relative to the per-peer header, following the common header.
pub mod peer_field {
    use std::ops::Range;
    pub const TYPE: Range<usize> = 0..1;
    pub const FLAGS: Range<usize> = 1..2;
    pub const DISTINGUISHER: Range<usize> = FLAGS.end..FLAGS.end + super::PEER_DISTINGUISHER_LEN;
    pub const ADDRESS: Range<usize> = DISTINGUISHER.end..DISTINGUISHER.end + super::ADDRESS_LEN;
    pub const IPV4: Range<usize> = ADDRESS.start + super::IPV4_PADDING_LEN..ADDRESS.end;
    pub const ASN: Range<usize> = ADDRESS.end..ADDRESS.end + size_of::<u32>();
    pub const BGP_ID: Range<usize> = ASN.end..ASN.end + size_of::<u32>();
    pub const SECONDS: Range<usize> = BGP_ID.end..BGP_ID.end + size_of::<u32>();
    pub const MICROSECONDS: Range<usize> = SECONDS.end..SECONDS.end + size_of::<u32>();
}

/// Absolute offsets in a Peer Up frame before the embedded OPEN messages.
pub mod peer_up_field {
    use std::ops::Range;
    pub const LOCAL_ADDRESS: Range<usize> =
        super::PEER_BODY_OFFSET..super::PEER_BODY_OFFSET + super::ADDRESS_LEN;
    pub const LOCAL_PORT: Range<usize> = LOCAL_ADDRESS.end..LOCAL_ADDRESS.end + size_of::<u16>();
    pub const REMOTE_PORT: Range<usize> = LOCAL_PORT.end..LOCAL_PORT.end + size_of::<u16>();
}

pub const PEER_BODY_OFFSET: usize = super::HEADER_LEN + PEER_HEADER_LEN;
pub const PEER_DISTINGUISHER_LEN: usize = 8;
pub const FSM_EVENT_LEN: usize = size_of::<u16>();
pub const TLV_TYPE_LEN: usize = size_of::<u16>();
pub const TLV_LENGTH_WIDTH: usize = size_of::<u16>();
pub const TLV_HEADER_LEN: usize = TLV_TYPE_LEN + TLV_LENGTH_WIDTH;
pub const TLV_INDEX_LEN: usize = size_of::<u16>();
pub const COMMON_TLV_INDEX: u16 = 0;
pub const ENTERPRISE_NUMBER_LEN: usize = 4;

pub mod message {
    pub const ROUTE_MONITORING: u8 = 0;
    pub const STATISTICS: u8 = 1;
    pub const PEER_DOWN: u8 = 2;
    pub const PEER_UP: u8 = 3;
    pub const INITIATION: u8 = 4;
    pub const TERMINATION: u8 = 5;
    pub const ROUTE_MIRRORING: u8 = 6;
}

pub mod peer_type {
    pub const GLOBAL: u8 = 0;
    pub const L3VPN: u8 = 1;
    pub const LOCAL: u8 = 2;
    pub const LOC_RIB: u8 = 3;
}

pub mod peer_flags {
    pub const NONE: u8 = 0;
    pub const IPV6: u8 = 0x80;
    pub const POST_POLICY: u8 = 0x40;
    pub const TWO_OCTET_ASN: u8 = 0x20;
    pub const ADJ_RIB_OUT: u8 = 0x10;
    pub const FILTERED: u8 = 0x08;
    pub const EXTENDED_FLAGS: u8 = 0x01;
    // The Loc-RIB peer type uses a separate flag layout.
    pub const LOC_RIB_FILTERED: u8 = 0x80;
}

pub mod peer_down {
    pub const LOCAL_NOTIFICATION: u8 = 1;
    pub const LOCAL_FSM: u8 = 2;
    pub const REMOTE_NOTIFICATION: u8 = 3;
    pub const REMOTE_CLOSED: u8 = 4;
    pub const DECONFIGURED: u8 = 5;
    pub const LOCAL_TLV: u8 = 6;
}

pub mod tlv_type {
    pub const SEQUENCE_NUMBER: u16 = 1;
    pub const EXTENDED_FLAGS: u16 = 2;
    pub const TIMESTAMP: u16 = 3;
    pub const GROUP: u16 = 4;
    pub const VRF_NAME: u16 = 5;
    pub const STATELESS_PARSING: u16 = 6;
    pub const BGP_MESSAGE: u16 = 7;
    pub const PATH_MARKING: u16 = 8;

    // Draft-19 uses the same numbers for different Route Monitoring TLVs.
    pub const LEGACY_STATELESS_PARSING: u16 = 1;
    pub const LEGACY_GROUP: u16 = 2;
    pub const LEGACY_VRF_NAME: u16 = 3;
    pub const LEGACY_BGP_MESSAGE: u16 = 4;
    pub const LEGACY_PATH_MARKING: u16 = 5;

    pub const STRING: u16 = 0;
    pub const SYS_DESCR: u16 = 1;
    pub const SYS_NAME: u16 = 2;
    pub const TERMINATION_REASON: u16 = 1;
    pub const PEER_VRF_NAME: u16 = 3;
    pub const MIRRORED_INFORMATION: u16 = 1;
    pub const STATS: u16 = 1;
    pub const MIRRORED_BGP_MESSAGE: u16 = 0;
}

pub mod rib_counter {
    /// Overall and per-AFI/SAFI statistics record types.
    pub const ADJ_IN: (u16, u16) = (7, 9);
    pub const LOCAL: (u16, u16) = (8, 10);
    pub const PRE_OUT: (u16, u16) = (14, 16);
    pub const POST_OUT: (u16, u16) = (15, 17);
    pub const PRE_IN: (u16, u16) = (18, 19);
    pub const POST_IN: (u16, u16) = (20, 21);
}

pub mod path_status {
    pub const BEST: u32 = 1 << 1;
    pub const PRIMARY: u32 = 1 << 3;
    pub const BACKUP: u32 = 1 << 4;
    pub const ADD_PATH: u32 = 1 << 7;
    pub const FILTERED_IN: u32 = 1 << 8;
    pub const FILTERED_OUT: u32 = 1 << 9;
}

pub const REASON_ROUTER_ID: u16 = 9;
