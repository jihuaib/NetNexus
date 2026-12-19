//! Strict one-TLV, IPv4-only view used by the read-only capture importer.
use crate::{frame_length, route_monitoring, Body, Peer, HEADER_LEN};
use anyhow::{bail, ensure, Result};
use netnexus_bgp_codec::{decode_update, DecodeContext, Update};
use std::net::{IpAddr, Ipv4Addr};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteMonitoringHeader {
    pub body_len: usize,
}
impl RouteMonitoringHeader {
    pub const SIZE: usize = HEADER_LEN;
    pub fn decode(bytes: [u8; Self::SIZE]) -> Result<Self> {
        ensure!(
            bytes[0] == 4 && bytes[5] == 0,
            "expected BMP v4 Route Monitoring"
        );
        Ok(Self {
            body_len: frame_length(&bytes)? - Self::SIZE,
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteMonitoring {
    pub peer: PeerHeader,
    pub update: Update,
}

pub fn decode_route_monitoring(mut body: &[u8], context: DecodeContext) -> Result<RouteMonitoring> {
    let mut header = Peer::decode(&mut body)?;
    ensure!(
        header.peer_type == 0 && header.raw_flags == 0,
        "only global IPv4 peers supported"
    );
    let IpAddr::V4(address) = header.address else {
        bail!("expected IPv4 peer")
    };
    let Body::RouteMonitoring { messages, tlvs } = route_monitoring(body, 4, &mut header)? else {
        bail!("expected Route Monitoring")
    };
    ensure!(
        tlvs.len() == 1 && tlvs[0].standard(7) && tlvs[0].index == Some(0) && !tlvs[0].group,
        "unexpected BGP TLV"
    );
    let peer = PeerHeader {
        distinguisher: header.distinguisher,
        address,
        asn: header.asn,
        bgp_identifier: header.bgp_identifier,
        timestamp_seconds: header.timestamp_seconds,
        timestamp_microseconds: header.timestamp_microseconds,
    };
    let update = decode_update(&messages[0], context)?;
    Ok(RouteMonitoring { peer, update })
}
