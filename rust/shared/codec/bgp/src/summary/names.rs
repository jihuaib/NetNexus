//! Shared labels for packet inspection and runtime summaries.

use crate::community::well_known;
use crate::{add_path, attr, error_code, link_tlv as ls, prefix_sid as sid, role};

pub fn role_name(role: u8) -> &'static str {
    match role {
        role::PROVIDER => "Provider",
        role::ROUTE_SERVER => "Route Server",
        role::ROUTE_SERVER_CLIENT => "Route Server Client",
        role::CUSTOMER => "Customer",
        role::PEER => "Peer",
        _ => "Unknown",
    }
}

pub fn direction(mode: u8) -> &'static str {
    match mode {
        add_path::RECEIVE => "Receive Only",
        add_path::SEND => "Send Only",
        add_path::BOTH => "Send/Receive",
        _ => "Unknown",
    }
}

pub fn notification(code: u8, subcode: u8) -> &'static str {
    let names: &[&str] = match code {
        error_code::HEADER => &[
            "Message Header Error",
            "Connection Not Synchronized",
            "Bad Message Length",
            "Bad Message Type",
        ],
        error_code::OPEN => &[
            "OPEN Message Error",
            "Unsupported Version Number",
            "Bad Peer AS",
            "Bad BGP Identifier",
            "Unsupported Optional Parameter",
            "Authentication Failure",
            "Unacceptable Hold Time",
            "Unsupported Capability",
        ],
        error_code::UPDATE => &[
            "UPDATE Message Error",
            "Malformed Attribute List",
            "Unrecognized Well-known Attribute",
            "Missing Well-known Attribute",
            "Attribute Flags Error",
            "Attribute Length Error",
            "Invalid ORIGIN Attribute",
            "AS Routing Loop",
            "Invalid NEXT_HOP Attribute",
            "Optional Attribute Error",
            "Invalid Network Field",
            "Malformed AS_PATH",
        ],
        error_code::HOLD_EXPIRED => &["Hold Timer Expired"],
        error_code::FSM => &[
            "Finite State Machine Error",
            "Unexpected Message in OpenSent State",
            "Unexpected Message in OpenConfirm State",
            "Unexpected Message in Established State",
        ],
        error_code::CEASE => &[
            "Cease",
            "Maximum Number of Prefixes Reached",
            "Administrative Shutdown",
            "Peer De-configured",
            "Administrative Reset",
            "Connection Rejected",
            "Other Configuration Change",
            "Connection Collision Resolution",
            "Out of Resources",
            "Hard Reset",
            "BFD Down",
        ],
        error_code::ROUTE_REFRESH => &["ROUTE-REFRESH Message Error", "Invalid Message Length"],
        _ => &[],
    };
    names.get(usize::from(subcode)).unwrap_or(&"Unknown")
}

pub fn attribute_name(code: u8) -> &'static str {
    match code {
        attr::ORIGIN => "ORIGIN",
        attr::AS_PATH => "AS_PATH",
        attr::NEXT_HOP => "NEXT_HOP",
        attr::MED => "MULTI_EXIT_DISC",
        attr::LOCAL_PREF => "LOCAL_PREF",
        attr::ATOMIC_AGGREGATE => "ATOMIC_AGGREGATE",
        attr::AGGREGATOR => "AGGREGATOR",
        attr::COMMUNITIES => "COMMUNITY",
        attr::ORIGINATOR_ID => "ORIGINATOR_ID",
        attr::CLUSTER_LIST => "CLUSTER_LIST",
        attr::MP_REACH => "MP_REACH_NLRI",
        attr::MP_UNREACH => "MP_UNREACH_NLRI",
        attr::EXTENDED_COMMUNITIES => "EXTENDED_COMMUNITIES",
        attr::AS4_PATH => "AS4_PATH",
        attr::AS4_AGGREGATOR => "AS4_AGGREGATOR",
        attr::PMSI_TUNNEL => "PMSI_TUNNEL",
        attr::TUNNEL_ENCAP => "TUNNEL_ENCAPSULATION",
        attr::LINK_STATE => "BGP_LS",
        attr::LARGE_COMMUNITIES => "LARGE_COMMUNITIES",
        attr::OTC => "OTC",
        attr::PREFIX_SID => "PREFIX_SID",
        _ => "UNKNOWN",
    }
}

pub fn standard_community(value: u32) -> Option<&'static str> {
    Some(match value {
        well_known::GRACEFUL_SHUTDOWN => "GRACEFUL_SHUTDOWN",
        well_known::ACCEPT_OWN => "ACCEPT_OWN",
        well_known::ROUTE_FILTER_TRANSLATED_V4 => "ROUTE_FILTER_TRANSLATED_v4",
        well_known::ROUTE_FILTER_V4 => "ROUTE_FILTER_v4",
        well_known::ROUTE_FILTER_TRANSLATED_V6 => "ROUTE_FILTER_TRANSLATED_v6",
        well_known::ROUTE_FILTER_V6 => "ROUTE_FILTER_v6",
        well_known::LLGR_STALE => "LLGR_STALE",
        well_known::NO_LLGR => "NO_LLGR",
        well_known::ACCEPT_OWN_NEXTHOP => "ACCEPT_OWN_NEXTHOP",
        well_known::STANDBY_PE => "STANDBY_PE",
        well_known::DOWNGRADE => "DOWNGRADE",
        well_known::BLACKHOLE => "BLACKHOLE",
        well_known::NO_EXPORT => "NO_EXPORT",
        well_known::NO_ADVERTISE => "NO_ADVERTISE",
        well_known::NO_EXPORT_SUBCONFED => "NO_EXPORT_SUBCONFED",
        well_known::NOPEER => "NOPEER",
        _ => return None,
    })
}

pub fn tunnel_name(kind: u16) -> &'static str {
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

pub fn pmsi_name(kind: u8) -> &'static str {
    [
        "No tunnel information",
        "RSVP-TE P2MP LSP",
        "mLDP P2MP LSP",
        "PIM-SSM Tree",
        "PIM-SM Tree",
        "BIDIR-PIM Tree",
        "Ingress Replication",
        "mLDP MP2MP LSP",
    ]
    .get(usize::from(kind))
    .unwrap_or(&"Unknown")
}

pub fn prefix_sid_name(depth: u8, kind: u8) -> &'static str {
    match (depth, kind) {
        (sid::TLV_DEPTH, sid::LABEL_INDEX) => "Label-Index",
        (sid::TLV_DEPTH, sid::ORIGINATOR_SRGB) => "Originator SRGB",
        (sid::TLV_DEPTH, sid::SRV6_VPN) => "SRv6-VPN SID (Deprecated)",
        (sid::TLV_DEPTH, sid::SRV6_L3_SERVICE) => "SRv6 L3 Service",
        (sid::TLV_DEPTH, sid::SRV6_L2_SERVICE) => "SRv6 L2 Service",
        (sid::TLV_DEPTH, sid::SRV6_TRANSPORT) => "SRv6 Transport",
        (sid::SUB_TLV_DEPTH, sid::SID_INFO) => "SRv6 SID Information",
        (sid::SUB_SUB_TLV_DEPTH, sid::SID_STRUCTURE) => "SRv6 SID Structure",
        _ => "Unknown",
    }
}

pub fn link_tlv_name(kind: usize) -> &'static str {
    match kind {
        ls::NODE_MSD => "Node MSD",
        ls::LINK_MSD => "Link MSD",
        ls::SRV6_CAPABILITIES => "SRv6 Capabilities",
        ls::SRV6_END_X => "SRv6 End.X SID",
        ls::ISIS_LAN_END_X => "IS-IS SRv6 LAN End.X SID",
        ls::OSPF_LAN_END_X => "OSPFv3 SRv6 LAN End.X SID",
        ls::SRV6_LOCATOR => "SRv6 Locator",
        ls::ENDPOINT_BEHAVIOR => "SRv6 Endpoint Behavior",
        ls::PEER_NODE_SID => "SRv6 BGP PeerNode SID",
        ls::SID_STRUCTURE => "SRv6 SID Structure",
        _ => crate::descriptor_name(kind).unwrap_or("Unknown"),
    }
}
