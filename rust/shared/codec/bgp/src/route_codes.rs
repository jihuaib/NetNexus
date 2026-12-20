//! BGP-LS, EVPN and segment routing identifiers shared with packet inspection.
pub mod link_tlv {
    pub const LOCAL_NODE: usize = 256;
    pub const REMOTE_NODE: usize = 257;
    pub const LINK_IDS: usize = 258;
    pub const IPV4_INTERFACE: usize = 259;
    pub const IPV4_NEIGHBOR: usize = 260;
    pub const IPV6_INTERFACE: usize = 261;
    pub const IPV6_NEIGHBOR: usize = 262;
    pub const MULTI_TOPOLOGY: usize = 263;
    pub const OSPF_ROUTE_TYPE: usize = 264;
    pub const IP_REACHABILITY: usize = 265;
    pub const NODE_MSD: usize = 266;
    pub const LINK_MSD: usize = 267;
    pub const AUTONOMOUS_SYSTEM: usize = 512;
    pub const BGP_LS_ID: usize = 513;
    pub const OSPF_AREA_ID: usize = 514;
    pub const IGP_ROUTER_ID: usize = 515;
    pub const BGP_ROUTER_ID: usize = 516;
    pub const MEMBER_AS: usize = 517;
    pub const SRV6_SID_INFO: usize = 518;
    pub const SR_POLICY: usize = 554;
    pub const NODE_FLAGS: usize = 1024;
    pub const OPAQUE_NODE: usize = 1025;
    pub const NODE_NAME: usize = 1026;
    pub const ISIS_AREA_ID: usize = 1027;
    pub const IPV4_ROUTER_ID: usize = 1028;
    pub const IPV6_ROUTER_ID: usize = 1029;
    pub const REMOTE_IPV4_ROUTER_ID: usize = 1030;
    pub const REMOTE_IPV6_ROUTER_ID: usize = 1031;
    pub const SRV6_CAPABILITIES: usize = 1038;
    pub const ADMIN_GROUP: usize = 1088;
    pub const MAX_LINK_BANDWIDTH: usize = 1089;
    pub const MAX_RESERVABLE_BANDWIDTH: usize = 1090;
    pub const UNRESERVED_BANDWIDTH: usize = 1091;
    pub const TE_METRIC: usize = 1092;
    pub const LINK_PROTECTION: usize = 1093;
    pub const MPLS_PROTOCOL_MASK: usize = 1094;
    pub const IGP_METRIC: usize = 1095;
    pub const SHARED_RISK_LINK_GROUP: usize = 1096;
    pub const OPAQUE_LINK: usize = 1097;
    pub const LINK_NAME: usize = 1098;
    pub const SRV6_END_X: usize = 1106;
    pub const ISIS_LAN_END_X: usize = 1107;
    pub const OSPF_LAN_END_X: usize = 1108;
    pub const IGP_FLAGS: usize = 1152;
    pub const IGP_ROUTE_TAG: usize = 1153;
    pub const IGP_EXTENDED_ROUTE_TAG: usize = 1154;
    pub const PREFIX_METRIC: usize = 1155;
    pub const OSPF_FORWARDING_ADDRESS: usize = 1156;
    pub const OPAQUE_PREFIX: usize = 1157;
    pub const SRV6_LOCATOR: usize = 1162;
    pub const SR_POLICY_FIRST: usize = 1201;
    pub const SR_CANDIDATE_STATE: usize = 1202;
    pub const SR_CANDIDATE_NAME: usize = 1203;
    pub const SR_SEGMENT_LIST: usize = 1205;
    pub const SR_SEGMENT: usize = 1206;
    pub const SRV6_BINDING_SID: usize = 1212;
    pub const SR_POLICY_NAME: usize = 1213;
    pub const SR_POLICY_LAST: usize = 1217;
    pub const ENDPOINT_BEHAVIOR: usize = 1250;
    pub const PEER_NODE_SID: usize = 1251;
    pub const SID_STRUCTURE: usize = 1252;
    pub const MSD_PAIR_LEN: usize = 2;
    pub const MULTI_TOPOLOGY_MASK: usize = 0x0fff;
    pub const HEADER_LEN: usize = 4;
}

pub mod link_msd {
    pub const BASE_MPLS_IMPOSITION: u8 = 1;
    pub const SRH_MAX_SEGMENTS_LEFT: u8 = 41;
    pub const SRH_MAX_END_POP: u8 = 42;
    pub const SRH_MAX_H_ENCAPS: u8 = 44;
    pub const SRH_MAX_END_D: u8 = 45;
}

pub mod link_field {
    pub const POLICY_ENDPOINT_IPV6: u8 = 0x80;
    pub const POLICY_ORIGINATOR_IPV6: u8 = 0x40;
    pub const SRV6_O_FLAG: u16 = 0x4000;
    pub const ISIS_METRIC_MASK: u8 = 0x3f;
    pub const SRV6_END_X_BASE: usize = 6;
    pub const ISIS_SYSTEM_ID: usize = 6;
    pub const SRV6_LOCATOR_HEADER: usize = 8;
    pub const PEER_NODE_SID_LEN: usize = 12;
    pub const SR_LIST_HEADER: usize = 12;
    pub const SR_LIST_WEIGHT: usize = 8;
    pub const SEGMENT_HEADER: usize = 4;
    pub const MPLS_SEGMENT: u8 = 1;
    pub const SRV6_SEGMENT: u8 = 2;
    pub const MPLS_SHIFT: u32 = 12;
    pub const BINDING_SID_OFFSET: usize = 4;
}

pub mod link_nlri {
    pub const NODE: usize = 1;
    pub const LINK: usize = 2;
    pub const IPV4_PREFIX: usize = 3;
    pub const IPV6_PREFIX: usize = 4;
    pub const SR_POLICY: usize = 5;
    pub const SRV6_SID: usize = 6;
}

pub mod link_protocol {
    pub const ISIS_L1: u8 = 1;
    pub const ISIS_L2: u8 = 2;
    pub const OSPF_V2: u8 = 3;
    pub const DIRECT: u8 = 4;
    pub const STATIC: u8 = 5;
    pub const OSPF_V3: u8 = 6;
    pub const BGP: u8 = 7;
    pub const SEGMENT_ROUTING: u8 = 9;
}

pub mod evpn {
    pub const HEADER_LEN: usize = 2;
    pub const AUTO_DISCOVERY: u8 = 1;
    pub const MAC_IP: u8 = 2;
    pub const INCLUSIVE_MULTICAST: u8 = 3;
    pub const ETHERNET_SEGMENT: u8 = 4;
    pub const IP_PREFIX: u8 = 5;
    pub const ESI_LEN: usize = 10;
    pub const NO_IP_BITS: u8 = 0;
    pub const IPV4_PREFIX_LEN: u8 = 34;
    pub const IPV6_PREFIX_LEN: u8 = 58;

    /// Interpretation of the 24-bit forwarding field depends on the
    /// Encapsulation Extended Community accompanying an EVPN route.
    pub fn label_type(tunnel_type: u16) -> &'static str {
        match tunnel_type {
            8 | 9 | 12 | 19 => "vni",   // VXLAN, NVGRE, VXLAN GPE, Geneve
            6 | 10 | 11 | 13 => "mpls", // MPLS over IPsec, native, GRE, UDP
            _ => "unknown",
        }
    }
}

pub mod prefix_sid {
    pub const LABEL_INDEX: u8 = 1;
    pub const ORIGINATOR_SRGB: u8 = 3;
    pub const SRV6_VPN: u8 = 4;
    pub const SRV6_L3_SERVICE: u8 = 5;
    pub const SRV6_L2_SERVICE: u8 = 6;
    pub const SRV6_TRANSPORT: u8 = 7;
    pub const SID_INFO: u8 = 1;
    pub const SID_STRUCTURE: u8 = 1;
    pub const TLV_DEPTH: u8 = 0;
    pub const SUB_TLV_DEPTH: u8 = 1;
    pub const SUB_SUB_TLV_DEPTH: u8 = 2;
    pub const HEADER_LEN: usize = 3;
    pub const SRGB_RANGE_LEN: usize = 6;
}

pub mod flow_spec {
    pub const EXTENDED_LENGTH: u8 = 0xf0;
    pub const DST_PREFIX: u8 = 1;
    pub const SRC_PREFIX: u8 = 2;
    pub const TCP_FLAGS: u8 = 9;
    pub const FRAGMENT: u8 = 12;
    pub const FLOW_LABEL: u8 = 13;
    pub const END: u8 = 0x80;
    pub const AND: u8 = 0x40;
    pub const LENGTH_SHIFT: u8 = 4;
    pub const LENGTH_MASK: u8 = 0x03;
    pub const BITMASK_OPERATOR: u8 = 0x03;
    pub const NUMERIC_OPERATOR: u8 = 0x07;
}

pub mod mpls {
    pub const LABEL_LEN: usize = 3;
    pub const LABEL_BITS: u8 = (LABEL_LEN * super::OCTET_BITS) as u8;
    pub const LABEL_SHIFT: u32 = 4;
    pub const MAX_LABEL: u32 = 0x000f_ffff;
    pub const WITHDRAWAL_LABEL: u32 = 0x80_0000;
    pub const LEGACY_WITHDRAWAL_LABEL: u32 = 0;
    pub const BOTTOM_OF_STACK: u8 = 0x01;
    pub const TRAFFIC_CLASS_MASK: u8 = 0x0e;

    pub fn label_fields([a, b, c]: [u8; LABEL_LEN]) -> (u32, u32, u8, bool) {
        let raw = u32::from_be_bytes([0, a, b, c]);
        (
            raw,
            raw >> LABEL_SHIFT,
            (c & TRAFFIC_CLASS_MASK) >> 1,
            c & BOTTOM_OF_STACK != 0,
        )
    }
}

pub const OCTET_BITS: usize = u8::BITS as usize;
pub const RD_LEN: usize = 8;
pub const RD_BITS: u8 = (RD_LEN * OCTET_BITS) as u8;
pub const IPV4_BITS: u8 = u32::BITS as u8;
pub const IPV6_BITS: u8 = u128::BITS as u8;
pub const IPV4_LEN: usize = size_of::<u32>();
pub const IPV6_LEN: usize = size_of::<u128>();

pub const AFI_SAFI_LEN: usize = crate::AFI_LEN + 1;
pub const IPV6_PAIR_LEN: usize = 2 * IPV6_LEN;
pub const SR_POLICY_COLOR: usize = 1 + size_of::<u32>();
pub const SR_POLICY_ENDPOINT: usize = SR_POLICY_COLOR + size_of::<u32>();
pub const SR_POLICY_IPV4_LEN: usize = SR_POLICY_ENDPOINT + IPV4_LEN;
pub const SR_POLICY_IPV6_LEN: usize = SR_POLICY_ENDPOINT + IPV6_LEN;

pub mod mvpn {
    pub const HEADER_LEN: usize = 2;
    pub const INTRA_AS_I_PMSI_AD: u8 = 1;
    pub const INTER_AS_I_PMSI_AD: u8 = 2;
    pub const S_PMSI_AD: u8 = 3;
    pub const LEAF_AD: u8 = 4;
    pub const SOURCE_ACTIVE_AD: u8 = 5;
    pub const SHARED_TREE_JOIN: u8 = 6;
    pub const SOURCE_TREE_JOIN: u8 = 7;
}

pub mod unreachability {
    pub const REPORTER: u8 = 1;
    pub const REASON: u8 = 1;
    pub const TIMESTAMP: u8 = 2;
    pub const REASON_LEN: usize = size_of::<u16>();
    pub const TIMESTAMP_LEN: usize = size_of::<u64>();
    pub const REPORTER_LEN: usize = super::IPV4_LEN + size_of::<u32>();
    pub const PREFIX_LENGTH_OFFSET: usize = size_of::<u16>();
    pub const PREFIX_OFFSET: usize = PREFIX_LENGTH_OFFSET + 1;
    pub const TLV_HEADER_LEN: usize = 1 + size_of::<u16>();
}

pub mod qp {
    pub const DQPN: u8 = 1;
    pub const PREFIX: u8 = 2;
    pub const MAX_DQPN_BITS: u8 = 24;
}

pub mod rd_type {
    // The two-octet type field has a zero high octet for these encodings.
    pub const TWO_OCTET_AS: u8 = 0;
    pub const IPV4: u8 = 1;
    pub const FOUR_OCTET_AS: u8 = 2;
}

pub mod origin {
    pub const IGP: u8 = crate::Origin::Igp as u8;
    pub const EGP: u8 = crate::Origin::Egp as u8;
    pub const INCOMPLETE: u8 = crate::Origin::Incomplete as u8;
}
