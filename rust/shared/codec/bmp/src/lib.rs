//! BMP v3 and v4 framing, peer metadata and TLVs. Session ownership, routes
//! and negotiated contexts stay with the caller. Embedded BGP packets are
//! always interpreted by netnexus-bgp-codec.
mod subset;
mod tlv;

use anyhow::{bail, ensure, Result};
use netnexus_bgp_codec::{self as bgp, BgpUpdate, Context, Open};
use netnexus_wire::{number, take};
use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
pub use subset::{decode_route_monitoring, PeerHeader, RouteMonitoring, RouteMonitoringHeader};
pub use tlv::{decode_tlvs, peer_down_tlvs, Tlv};

pub const HEADER_LEN: usize = 6;
// Restrict the allocation implied by an untrusted 32-bit common-header length.
pub const MAX_LEN: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Peer {
    pub peer_type: u8,
    pub raw_flags: u8,
    pub flags: u8,
    pub distinguisher: [u8; 8],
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
        matches!(version, 3 | 4),
        "unsupported BMP version {version}"
    );
    let len = u32::from_be_bytes(number(&mut header)?) as usize;
    let [kind] = number(&mut header)?;
    let min = if matches!(kind, 0..=3 | 6) {
        HEADER_LEN + 42
    } else {
        HEADER_LEN
    };
    ensure!((min..=MAX_LEN).contains(&len), "invalid BMP length {len}");
    Ok(len)
}

fn address(input: &mut &[u8], kind: u8, flags: u8) -> Result<IpAddr> {
    if kind == 3 {
        take(input, 16)?;
        return Ok(Ipv4Addr::UNSPECIFIED.into());
    }
    if flags & 0x80 != 0 {
        return Ok(Ipv6Addr::from(number::<16>(input)?).into());
    }
    take(input, 12)?;
    Ok(Ipv4Addr::from(number::<4>(input)?).into())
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
            bgp_identifier: Ipv4Addr::from(number::<4>(input)?),
            timestamp_seconds: u32::from_be_bytes(number(input)?),
            timestamp_microseconds: u32::from_be_bytes(number(input)?),
        })
    }

    fn extended_flags(&mut self, tlvs: &[Tlv]) {
        if let Some(flags) = tlvs.iter().find(|t| t.standard(2) && !t.value.is_empty()) {
            let value = &flags.value;
            let last = value[value.len() - 1];
            self.flags = if value.len() <= 4
                && last & 7 == 0
                && value[..value.len() - 1].iter().all(|&v| v == 0)
            {
                last
            } else {
                value[0]
            };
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

fn route_monitoring(mut input: &[u8], version: u8, peer: &mut Peer) -> Result<Body> {
    let mut messages = Vec::new();
    let mut tlvs = Vec::new();
    if version == 3 {
        while !input.is_empty() {
            let len = bgp::monitored_frame_length(input)?;
            messages.push(take(&mut input, len)?.to_vec());
        }
    } else {
        tlvs = decode_tlvs(input, true)?;
        // draft-19 type 4 became a group in draft-20. Prefer type 7 to
        // disambiguate it, and check the complete embedded BGP frame.
        let modern = tlvs.iter().any(|t| t.standard(7));
        if modern {
            peer.extended_flags(&tlvs);
        }
        let kind = if modern { 7 } else { 4 };
        for tlv in tlvs.iter().filter(|t| t.standard(kind)) {
            ensure!(
                bgp::monitored_frame_length(&tlv.value)? == tlv.value.len(),
                "invalid embedded BGP message length"
            );
            messages.push(tlv.value.clone());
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
    let received = if peer.peer_type == 3 && !input.starts_with(&[255; 16]) {
        sent.clone()
    } else {
        open(&mut input)?
    };
    let tlvs = tlv::peer_up(input, version)?;
    if version == 4 {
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
    let kind = bytes[5];
    let mut input = &bytes[HEADER_LEN..];
    let mut peer = None;
    let mut tlvs = Vec::new();
    let body = match kind {
        0..=3 | 6 => {
            let mut header = Peer::decode(&mut input)?;
            let body = match kind {
                0 | 6 if inspect && version == 4 => {
                    let records = decode_tlvs(input, true)?;
                    if records.iter().any(|t| t.standard(7)) {
                        header.extended_flags(&records);
                    }
                    if kind == 0 {
                        Body::RouteMonitoring {
                            messages: vec![],
                            tlvs: records,
                        }
                    } else {
                        Body::RouteMirroring(records)
                    }
                }
                0 => route_monitoring(input, version, &mut header)?,
                1 => {
                    let records = tlv::statistics(input, version, &mut tlvs)?;
                    if version == 4 {
                        header.extended_flags(&tlvs);
                    }
                    Body::Statistics(records)
                }
                2 => {
                    let [reason] = number(&mut input)?;
                    tlvs = peer_down_tlvs(reason, input)?;
                    if version == 4 {
                        header.extended_flags(&tlvs);
                    }
                    Body::PeerDown {
                        reason,
                        data: input.to_vec(),
                    }
                }
                3 => peer_up(input, version, &mut header)?,
                _ => Body::RouteMirroring(decode_tlvs(input, false)?),
            };
            peer = Some(header);
            body
        }
        4 => Body::Initiation(decode_tlvs(input, false)?),
        5 => Body::Termination(decode_tlvs(input, false)?),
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
    decode_marked_update(bytes, ctx, &[], 0)
}

/// Path Marking can indicate Add-Path on an exported RIB even when the
/// monitored session did not negotiate it. This override is per message.
pub fn decode_marked_update(
    bytes: &[u8],
    ctx: &Context,
    tlvs: &[Tlv],
    marking: u16,
) -> Result<BgpUpdate> {
    let add_path = marked_add_path(tlvs, marking);
    bgp::decode_monitored_update(bytes, ctx, add_path).or_else(|original| {
        let fallback = Context {
            four_octet_asns: !ctx.four_octet_asns,
            add_path: ctx.add_path.clone(),
        };
        bgp::decode_monitored_update(bytes, &fallback, add_path).map_err(|_| original)
    })
}

pub fn marked_add_path(tlvs: &[Tlv], marking: u16) -> bool {
    tlvs.iter()
        .any(|t| t.kind == marking && t.value.get(3).is_some_and(|v| v & 0x80 != 0))
}
