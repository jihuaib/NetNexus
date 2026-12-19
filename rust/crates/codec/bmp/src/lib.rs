//! BMP v4 Route Monitoring framing and peer metadata. Embedded messages are
//! decoded by the same BGP codec used outside the monitoring protocol.
use anyhow::{ensure, Result};
use netnexus_bgp_codec::{decode_update, DecodeContext, Update};
use netnexus_wire::{number, take, word};
use std::net::Ipv4Addr;

/// Validated common header. Only v4 Route Monitoring is supported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteMonitoringHeader {
    pub body_len: usize,
}

impl RouteMonitoringHeader {
    pub const SIZE: usize = 6;

    pub fn decode(bytes: [u8; Self::SIZE]) -> Result<Self> {
        let [version, a, b, c, d, kind] = bytes;
        ensure!(version == 4, "expected BMP v4");
        let length = u32::from_be_bytes([a, b, c, d]) as usize;
        ensure!(
            length >= Self::SIZE && kind == 0,
            "expected Route Monitoring"
        );
        Ok(Self {
            body_len: length - Self::SIZE,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerHeader {
    pub distinguisher: [u8; 8],
    pub address: Ipv4Addr,
    pub asn: u32,
    pub bgp_identifier: Ipv4Addr,
    pub timestamp_seconds: u32,
    pub timestamp_microseconds: u32,
}

impl PeerHeader {
    fn decode(input: &mut &[u8]) -> Result<Self> {
        let [peer_type, flags] = number(input)?;
        ensure!(
            peer_type == 0 && flags == 0,
            "only global IPv4 peers supported"
        );
        let distinguisher = number(input)?;
        take(input, 12)?; // IPv4 address padding
        Ok(Self {
            distinguisher,
            address: Ipv4Addr::from(number::<4>(input)?),
            asn: u32::from_be_bytes(number(input)?),
            bgp_identifier: Ipv4Addr::from(number::<4>(input)?),
            timestamp_seconds: u32::from_be_bytes(number(input)?),
            timestamp_microseconds: u32::from_be_bytes(number(input)?),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteMonitoring {
    pub peer: PeerHeader,
    pub update: Update,
}

/// Decode one complete body following the common header. This subset accepts
/// exactly one BGP Message TLV (type 7, index 0) carrying an UPDATE.
pub fn decode_route_monitoring(mut body: &[u8], context: DecodeContext) -> Result<RouteMonitoring> {
    let peer = PeerHeader::decode(&mut body)?;
    ensure!(word(&mut body)? == 7, "missing BGP Message TLV");
    let length = word(&mut body)?;
    ensure!(
        word(&mut body)? == 0 && length == body.len(),
        "unexpected BGP TLV"
    );
    let update = decode_update(body, context)?;
    Ok(RouteMonitoring { peer, update })
}
