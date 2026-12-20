//! BMP v3 and v4 framing, peer metadata and TLVs. Session ownership, routes
//! and negotiated contexts stay with the caller. Embedded BGP packets are
//! always interpreted by netnexus-bgp-codec.
mod codes;
pub mod encode;
mod subset;
mod tlv;

use anyhow::{bail, ensure, Result};
pub use codes::*;
use netnexus_bgp_codec::{self as bgp, BgpUpdate, Context, Open};
use netnexus_wire::{number, take};
use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
pub use subset::{decode_route_monitoring, PeerHeader, RouteMonitoring, RouteMonitoringHeader};
pub use tlv::{decode_tlvs, path_reason, peer_down_tlvs, tlv_name, Tlv, PATH_STATUS_NAMES};

pub const HEADER_LEN: usize = 6;
// Restrict the allocation implied by an untrusted 32-bit common-header length.
pub const MAX_LEN: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Peer {
    pub peer_type: u8,
    pub raw_flags: u8,
    pub flags: u8,
    pub distinguisher: [u8; PEER_DISTINGUISHER_LEN],
    pub address: IpAddr,
    pub asn: u32,
    pub bgp_identifier: Ipv4Addr,
    pub timestamp_seconds: u32,
    pub timestamp_microseconds: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
#[allow(clippy::large_enum_variant)] // Peer-up carries both OPENs by value.
pub enum Body {
    PeerUp {
        local_address: IpAddr,
        local_port: u16,
        remote_port: u16,
        sent: Open,
        received: Open,
        tlvs: Vec<Tlv>,
    },
    PeerDown {
        reason: u8,
        data: Vec<u8>,
    },
    RouteMonitoring {
        messages: Vec<Vec<u8>>,
        tlvs: Vec<Tlv>,
    },
    Statistics(Vec<Tlv>),
    Initiation(Vec<Tlv>),
    Termination(Vec<Tlv>),
    RouteMirroring(Vec<Tlv>),
    Unknown {
        kind: u8,
        data: Vec<u8>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    pub version: u8,
    pub peer: Option<Peer>,
    pub body: Body,
    /// Outer TLVs for v4 statistics and the reason-specific Peer Down trailer.
    pub tlvs: Vec<Tlv>,
}

pub fn frame_length(mut header: &[u8]) -> Result<usize> {
    let [version] = number(&mut header)?;
    ensure!(
        matches!(version, V3 | V4),
        "unsupported BMP version {version}"
    );
    let len = u32::from_be_bytes(number(&mut header)?) as usize;
    let [kind] = number(&mut header)?;
    let min = if matches!(
        kind,
        message::ROUTE_MONITORING..=message::PEER_UP | message::ROUTE_MIRRORING
    ) {
        PEER_BODY_OFFSET
    } else {
        HEADER_LEN
    };
    ensure!((min..=MAX_LEN).contains(&len), "invalid BMP length {len}");
    Ok(len)
}

fn address(input: &mut &[u8], kind: u8, flags: u8) -> Result<IpAddr> {
    if kind == peer_type::LOC_RIB {
        take(input, ADDRESS_LEN)?;
        return Ok(Ipv4Addr::UNSPECIFIED.into());
    }
    if flags & peer_flags::IPV6 != 0 {
        return Ok(Ipv6Addr::from(number::<ADDRESS_LEN>(input)?).into());
    }
    take(input, IPV4_PADDING_LEN)?;
    Ok(Ipv4Addr::from(number::<{ bgp::IPV4_LEN }>(input)?).into())
}

impl Peer {
    fn decode(input: &mut &[u8]) -> Result<Self> {
        let [peer_type, flags] = number(input)?;
        Ok(Self {
            peer_type,
            raw_flags: flags,
            flags,
            distinguisher: number(input)?,
            address: address(input, peer_type, flags)?,
            asn: u32::from_be_bytes(number(input)?),
            bgp_identifier: Ipv4Addr::from(number::<{ bgp::IPV4_LEN }>(input)?),
            timestamp_seconds: u32::from_be_bytes(number(input)?),
            timestamp_microseconds: u32::from_be_bytes(number(input)?),
        })
    }

    fn extended_flags(&mut self, tlvs: &[Tlv]) {
        if let Some(flags) = tlvs.iter().find_map(Tlv::extended_peer_flags) {
            self.flags = flags;
        }
    }
}

fn open(input: &mut &[u8]) -> Result<Open> {
    let len = bgp::frame_length(input)?;
    let bgp::Message::Open(open) = bgp::decode_message(take(input, len)?, &Context::default())?
    else {
        bail!("expected embedded BGP OPEN")
    };
    Ok(open)
}

// Both v3 payloads and individual v4 BGP Message TLVs can contain a batch.
// Limit each read to its container, even if a second TLV follows immediately.
fn embedded_messages(mut input: &[u8], messages: &mut Vec<Vec<u8>>) -> Result<()> {
    ensure!(!input.is_empty(), "empty Route Monitoring BGP message");
    while !input.is_empty() {
        let len = bgp::monitored_frame_length(input)?;
        messages.push(take(&mut input, len)?.to_vec());
    }
    Ok(())
}

fn route_monitoring(input: &[u8], version: u8, peer: &mut Peer) -> Result<Body> {
    let mut messages = Vec::new();
    let mut tlvs = Vec::new();
    if version == V3 {
        embedded_messages(input, &mut messages)?;
    } else {
        tlvs = decode_tlvs(input, true)?;
        // draft-19 type 4 became a group in draft-20. Prefer type 7 to
        // disambiguate it, and check the complete embedded BGP frame.
        let modern = tlvs.iter().any(|t| t.standard(tlv_type::BGP_MESSAGE));
        if modern {
            peer.extended_flags(&tlvs);
        }
        let kind = if modern {
            tlv_type::BGP_MESSAGE
        } else {
            tlv_type::LEGACY_BGP_MESSAGE
        };
        for tlv in tlvs.iter().filter(|t| t.standard(kind)) {
            embedded_messages(&tlv.value, &mut messages)?;
        }
    }
    ensure!(!messages.is_empty(), "missing Route Monitoring BGP message");
    Ok(Body::RouteMonitoring { messages, tlvs })
}

fn peer_up(mut input: &[u8], version: u8, peer: &mut Peer) -> Result<Body> {
    let local_address = address(&mut input, peer.peer_type, peer.raw_flags)?;
    let local_port = u16::from_be_bytes(number(&mut input)?);
    let remote_port = u16::from_be_bytes(number(&mut input)?);
    let sent = open(&mut input)?;
    let received = if peer.peer_type == peer_type::LOC_RIB && !input.starts_with(&bgp::MARKER) {
        sent.clone()
    } else {
        open(&mut input)?
    };
    let tlvs = tlv::peer_up(input, version)?;
    if version == V4 {
        peer.extended_flags(&tlvs);
    }
    Ok(Body::PeerUp {
        local_address,
        local_port,
        remote_port,
        sent,
        received,
        tlvs,
    })
}

pub fn decode_message(bytes: &[u8]) -> Result<Message> {
    decode(bytes, false)
}

/// Keep individual v4 BGP Message TLVs intact for packet inspection. One
/// TLV can contain a batch or a damaged frame. It must never consume bytes
/// from the following TLV. Collectors retain their stricter validation.
pub fn inspect_message(bytes: &[u8]) -> Result<Message> {
    decode(bytes, true)
}

fn decode(bytes: &[u8], inspect: bool) -> Result<Message> {
    ensure!(
        frame_length(bytes)? == bytes.len(),
        "BMP message length mismatch"
    );
    let version = bytes[0];
    let kind = bytes[TYPE_OFFSET];
    let mut input = &bytes[HEADER_LEN..];
    let mut peer = None;
    let mut tlvs = Vec::new();
    let body = match kind {
        message::ROUTE_MONITORING..=message::PEER_UP | message::ROUTE_MIRRORING => {
            let mut header = Peer::decode(&mut input)?;
            let body = match kind {
                message::ROUTE_MONITORING | message::ROUTE_MIRRORING
                    if inspect && version == V4 =>
                {
                    let records = decode_tlvs(input, true)?;
                    if records.iter().any(|t| t.standard(tlv_type::BGP_MESSAGE)) {
                        header.extended_flags(&records);
                    }
                    if kind == message::ROUTE_MONITORING {
                        Body::RouteMonitoring {
                            messages: vec![],
                            tlvs: records,
                        }
                    } else {
                        Body::RouteMirroring(records)
                    }
                }
                message::ROUTE_MONITORING => route_monitoring(input, version, &mut header)?,
                message::STATISTICS => {
                    let records = tlv::statistics(input, version, &mut tlvs)?;
                    if version == V4 {
                        header.extended_flags(&tlvs);
                    }
                    Body::Statistics(records)
                }
                message::PEER_DOWN => {
                    let [reason] = number(&mut input)?;
                    tlvs = peer_down_tlvs(reason, input)?;
                    if version == V4 {
                        header.extended_flags(&tlvs);
                    }
                    Body::PeerDown {
                        reason,
                        data: input.to_vec(),
                    }
                }
                message::PEER_UP => peer_up(input, version, &mut header)?,
                _ => Body::RouteMirroring(decode_tlvs(input, false)?),
            };
            peer = Some(header);
            body
        }
        message::INITIATION => Body::Initiation(decode_tlvs(input, false)?),
        message::TERMINATION => Body::Termination(decode_tlvs(input, false)?),
        _ => Body::Unknown {
            kind,
            data: input.to_vec(),
        },
    };
    Ok(Message {
        version,
        peer,
        body,
        tlvs,
    })
}

/// Some collectors export a legacy AS_PATH despite the peer OPEN. Retry only
/// the ASN width, keeping the negotiated Add-Path direction unchanged.
pub fn decode_update(bytes: &[u8], ctx: &Context) -> Result<BgpUpdate> {
    const NO_PATH_MARKING: u16 = 0;
    decode_marked_update(bytes, ctx, &[], NO_PATH_MARKING)
}

/// Path Marking can indicate Add-Path on an exported RIB even when the
/// monitored session did not negotiate it. This override is per message.
pub fn decode_marked_update(
    bytes: &[u8],
    ctx: &Context,
    tlvs: &[Tlv],
    marking: u16,
) -> Result<BgpUpdate> {
    decode_marked_update_with_width(bytes, ctx, tlvs, marking).map(|(update, _)| update)
}

/// Return the ASN width actually used, including any per-message fallback.
/// Do not change the negotiated context for subsequent reports.
pub fn decode_marked_update_with_width(
    bytes: &[u8],
    ctx: &Context,
    tlvs: &[Tlv],
    marking: u16,
) -> Result<(BgpUpdate, bool)> {
    let add_path = marked_add_path(tlvs, marking);
    bgp::decode_monitored_update(bytes, ctx, add_path)
        .map(|update| (update, ctx.four_octet_asns))
        .or_else(|original| {
            let fallback = Context {
                four_octet_asns: !ctx.four_octet_asns,
                add_path: ctx.add_path.clone(),
            };
            bgp::decode_monitored_update(bytes, &fallback, add_path)
                .map(|update| (update, fallback.four_octet_asns))
                .map_err(|_| original)
        })
}

pub fn marked_add_path(tlvs: &[Tlv], marking: u16) -> bool {
    const ADD_PATH: u8 = path_status::ADD_PATH as u8;
    tlvs.iter().any(|t| {
        t.standard(marking)
            && t.value
                .get(PATH_STATUS_LEN - 1)
                .is_some_and(|v| v & ADD_PATH != 0)
    })
}
