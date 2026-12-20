use crate::{
    message, peer_down, tlv_type, COMMON_TLV_INDEX, ENTERPRISE_FLAG, GROUP_FLAG, TLV_HEADER_LEN, V4,
};
use anyhow::{ensure, Result};
use netnexus_bgp_codec as bgp;
use netnexus_wire::{number, take, word};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tlv {
    pub kind: u16,
    pub index: Option<u16>,
    pub group: bool,
    pub enterprise: Option<u32>,
    pub value: Vec<u8>,
}
impl Tlv {
    pub(super) fn standard(&self, kind: u16) -> bool {
        self.enterprise.is_none() && self.kind == kind
    }

    /// Decode the common TLVs after the container has selected the draft.
    /// The same type numbers have different meanings in draft-19.
    pub fn sequence_number(&self) -> Option<u64> {
        if !self.standard(tlv_type::SEQUENCE_NUMBER) {
            return None;
        }
        match self.value.len() {
            n if n == size_of::<u32>() => Some(u64::from(u32::from_be_bytes(
                self.value.as_slice().try_into().ok()?,
            ))),
            n if n == size_of::<u64>() => {
                Some(u64::from_be_bytes(self.value.as_slice().try_into().ok()?))
            }
            _ => None,
        }
    }

    pub fn timestamp(&self) -> Option<(Option<u16>, u32, u32)> {
        if !self.standard(tlv_type::TIMESTAMP) {
            return None;
        }
        let prefix = self.value.len().checked_sub(2 * size_of::<u32>())?;
        let (kind, mut time) = self.value.split_at(prefix);
        let kind = match kind {
            [] => None,
            [k] => Some(u16::from(*k)),
            [a, b] => Some(u16::from_be_bytes([*a, *b])),
            _ => return None,
        };
        Some((
            kind,
            u32::from_be_bytes(number(&mut time).ok()?),
            u32::from_be_bytes(number(&mut time).ok()?),
        ))
    }

    pub fn extended_peer_flags(&self) -> Option<u8> {
        if !self.standard(tlv_type::EXTENDED_FLAGS) {
            return None;
        }
        let (last, leading) = self.value.split_last()?;
        const RESERVED_LOW_BITS: u8 = 0b111;
        Some(
            if self.value.len() <= size_of::<u32>()
                && last & RESERVED_LOW_BITS == 0
                && leading.iter().all(|&v| v == 0)
            {
                *last
            } else {
                self.value[0]
            },
        )
    }
}

#[derive(Clone, Copy)]
enum Layout {
    Plain,
    Indexed,
    CommonIndexed,
    Counter,
}

fn parse(mut input: &[u8], layout: Layout) -> Result<Vec<Tlv>> {
    let mut tlvs = Vec::new();
    while !input.is_empty() {
        let raw = u16::from_be_bytes(number(&mut input)?);
        let len = word(&mut input)?;
        let indexed = matches!(layout, Layout::Indexed)
            || (matches!(layout, Layout::CommonIndexed)
                && (tlv_type::SEQUENCE_NUMBER..=tlv_type::TIMESTAMP).contains(&raw));
        let index = if indexed {
            Some(u16::from_be_bytes(number(&mut input)?))
        } else {
            None
        };
        let mut value = take(&mut input, len)?;
        let vendor = raw & ENTERPRISE_FLAG != 0 && !matches!(layout, Layout::Counter);
        let enterprise = if vendor {
            Some(u32::from_be_bytes(number(&mut value)?))
        } else {
            None
        };
        tlvs.push(Tlv {
            kind: if vendor { raw & !ENTERPRISE_FLAG } else { raw },
            group: index.is_some_and(|v| v & GROUP_FLAG != 0),
            index: index.map(|v| v & !GROUP_FLAG),
            enterprise,
            value: value.to_vec(),
        });
    }
    Ok(tlvs)
}

pub fn decode_tlvs(input: &[u8], indexed: bool) -> Result<Vec<Tlv>> {
    parse(
        input,
        if indexed {
            Layout::Indexed
        } else {
            Layout::Plain
        },
    )
}

pub(super) fn peer_up(input: &[u8], version: u8) -> Result<Vec<Tlv>> {
    const SEQUENCE_LEN: usize = size_of::<u64>();
    const MIN_TIMESTAMP_LEN: usize = 8;
    const MAX_TIMESTAMP_LEN: usize = 10;
    const COMMON_INDEX_BYTES: [u8; crate::TLV_INDEX_LEN] = COMMON_TLV_INDEX.to_be_bytes();
    const INDEXED_SEQUENCE: [u8; TLV_HEADER_LEN + crate::TLV_INDEX_LEN] = [
        0,
        tlv_type::SEQUENCE_NUMBER as u8,
        0,
        SEQUENCE_LEN as u8,
        COMMON_INDEX_BYTES[0],
        COMMON_INDEX_BYTES[1],
    ];
    match parse(input, Layout::Plain) {
        Err(_) if version == V4 && input.starts_with(&INDEXED_SEQUENCE) => {
            let tlvs = parse(input, Layout::CommonIndexed)?;
            for tlv in &tlvs {
                if let Some(index) = tlv.index {
                    ensure!(
                        index == COMMON_TLV_INDEX && !tlv.group,
                        "invalid common TLV index"
                    );
                    let len = tlv.value.len();
                    ensure!(
                        matches!(
                            (tlv.kind, len),
                            (tlv_type::SEQUENCE_NUMBER, SEQUENCE_LEN)
                                | (tlv_type::EXTENDED_FLAGS, 1..)
                                | (tlv_type::TIMESTAMP, MIN_TIMESTAMP_LEN..=MAX_TIMESTAMP_LEN)
                        ),
                        "invalid common TLV length"
                    );
                }
            }
            Ok(tlvs)
        }
        result => result,
    }
}

pub fn peer_down_tlvs(reason: u8, mut input: &[u8]) -> Result<Vec<Tlv>> {
    match reason {
        peer_down::LOCAL_NOTIFICATION | peer_down::REMOTE_NOTIFICATION => {
            let size = bgp::frame_length(input)?;
            let packet = take(&mut input, size)?;
            ensure!(
                matches!(
                    bgp::decode_message(packet, &bgp::Context::default())?,
                    bgp::Message::Notification { .. }
                ),
                "expected BGP NOTIFICATION"
            );
        }
        peer_down::LOCAL_FSM => {
            take(&mut input, crate::FSM_EVENT_LEN)?;
        }
        peer_down::REMOTE_CLOSED..=peer_down::LOCAL_TLV => {}
        _ => return Ok(vec![]),
    }
    parse(input, Layout::Plain)
}

fn counters(mut input: &[u8]) -> Result<Vec<Tlv>> {
    let count = u32::from_be_bytes(number(&mut input)?) as usize;
    ensure!(
        count <= input.len() / TLV_HEADER_LEN,
        "truncated statistics report"
    );
    let records = parse(input, Layout::Counter)?;
    ensure!(records.len() == count, "invalid statistics record count");
    Ok(records)
}

pub(super) fn statistics(input: &[u8], version: u8, outer: &mut Vec<Tlv>) -> Result<Vec<Tlv>> {
    if version == V4 {
        if let Ok(tlvs) = parse(input, Layout::Plain) {
            if let Some(stats) = tlvs.iter().find(|t| t.standard(tlv_type::STATS)) {
                if let Ok(records) = counters(&stats.value) {
                    *outer = tlvs;
                    return Ok(records);
                }
            }
        }
    }
    // v3 and v4 draft-19 carry the count and counter records directly.
    counters(input)
}

/// Standard TLV labels shared by packet views and collector diagnostics.
pub fn tlv_name(kind: u8, code: u16, indexed: bool, legacy: bool) -> &'static str {
    use message::{
        INITIATION, PEER_DOWN, PEER_UP, ROUTE_MIRRORING, ROUTE_MONITORING, STATISTICS, TERMINATION,
    };
    use tlv_type as tlv;
    match (kind, code) {
        (INITIATION, tlv::STRING) => "String",
        (INITIATION, tlv::SYS_DESCR) => "sysDescr",
        (INITIATION, tlv::SYS_NAME) => "sysName",
        (INITIATION, tlv::LEGACY_VRF_NAME) => "VRF/Table Name",
        (TERMINATION, tlv::STRING) => "String",
        (TERMINATION, tlv::TERMINATION_REASON) => "Reason",
        (STATISTICS, tlv::STATS) => "Stats",
        (PEER_DOWN | PEER_UP, tlv::PEER_VRF_NAME) if !indexed => "VRF/Table Name",
        (ROUTE_MIRRORING, tlv::MIRRORED_BGP_MESSAGE) => "BGP Message",
        (ROUTE_MONITORING | ROUTE_MIRRORING, tlv::LEGACY_STATELESS_PARSING) if legacy => {
            "Stateless Parsing"
        }
        (ROUTE_MONITORING | ROUTE_MIRRORING, tlv::LEGACY_GROUP) if legacy => "Group",
        (ROUTE_MONITORING | ROUTE_MIRRORING, tlv::LEGACY_VRF_NAME) if legacy => "VRF/Table Name",
        (ROUTE_MONITORING | ROUTE_MIRRORING, tlv::LEGACY_BGP_MESSAGE) if legacy => "BGP Message",
        (ROUTE_MONITORING | ROUTE_MIRRORING, tlv::LEGACY_PATH_MARKING) if legacy => "Path Marking",
        (ROUTE_MONITORING | ROUTE_MIRRORING, tlv::GROUP) => "Group",
        (ROUTE_MONITORING | PEER_DOWN | PEER_UP | ROUTE_MIRRORING, tlv::VRF_NAME) => {
            "VRF/Table Name"
        }
        (ROUTE_MONITORING | ROUTE_MIRRORING, tlv::STATELESS_PARSING) => "Stateless Parsing",
        (ROUTE_MONITORING | ROUTE_MIRRORING, tlv::BGP_MESSAGE) => "BGP Message",
        (ROUTE_MONITORING | ROUTE_MIRRORING, tlv::PATH_MARKING) => "Path Marking",
        (_, tlv::SEQUENCE_NUMBER) => "Sequence Number",
        (_, tlv::EXTENDED_FLAGS) => "Extended Flags",
        (_, tlv::TIMESTAMP) => "Timestamp",
        _ => "Unknown",
    }
}

/// Bit order for the Path Marking status field.
pub const PATH_STATUS_NAMES: [&str; 12] = [
    "Invalid",
    "Best",
    "Nonselected",
    "Primary",
    "Backup",
    "Non-installed",
    "Best-external",
    "Add-Path",
    "Filtered in inbound policy",
    "Filtered in outbound policy",
    "Stale",
    "Suppressed",
];

pub fn path_reason(code: u16) -> String {
    const REASONS: [&str; 11] = [
        "Invalid due to AS loop",
        "Invalid due to unresolvable nexthop",
        "Not preferred for local preference",
        "Not preferred for AS Path Length",
        "Not preferred for origin",
        "Not preferred for MED",
        "Not preferred for peer type",
        "Not preferred for IGP cost",
        "Not preferred for router ID",
        "Not preferred for peer address",
        "Not preferred for AIGP",
    ];

    code.checked_sub(1)
        .and_then(|i| REASONS.get(usize::from(i)))
        .map_or_else(|| format!("Unknown(0x{code:04x})"), |name| name.to_string())
}
