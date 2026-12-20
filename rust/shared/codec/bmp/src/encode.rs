//! BMP v4 frames. A reporting peer supplies the original BGP bytes so that
//! diagnostic reports can also carry invalid UPDATEs without normalizing them.
use crate::{message, peer_type, tlv_type, Peer, HEADER_LEN, IPV4_PADDING_LEN, MAX_LEN, V4};
use anyhow::{ensure, Result};
use std::net::IpAddr;

fn address(out: &mut Vec<u8>, address: IpAddr) {
    match address {
        IpAddr::V4(ip) => {
            out.extend([0; IPV4_PADDING_LEN]);
            out.extend(ip.octets());
        }
        IpAddr::V6(ip) => out.extend(ip.octets()),
    }
}

fn frame(kind: u8, peer: Option<&Peer>, body: &[u8]) -> Result<Vec<u8>> {
    let len = HEADER_LEN + peer.map_or(0, |_| crate::PEER_HEADER_LEN) + body.len();
    ensure!(len <= MAX_LEN, "invalid BMP length {len}");
    let mut out = Vec::with_capacity(len);
    out.push(V4);
    out.extend((len as u32).to_be_bytes());
    out.push(kind);
    if let Some(peer) = peer {
        out.extend([peer.peer_type, peer.raw_flags]);
        out.extend(peer.distinguisher);
        if peer.peer_type == peer_type::LOC_RIB {
            out.extend([0; crate::ADDRESS_LEN]);
        } else {
            address(&mut out, peer.address);
        }
        out.extend(peer.asn.to_be_bytes());
        out.extend(peer.bgp_identifier.octets());
        out.extend(peer.timestamp_seconds.to_be_bytes());
        out.extend(peer.timestamp_microseconds.to_be_bytes());
    }
    out.extend_from_slice(body);
    Ok(out)
}

fn tlv(out: &mut Vec<u8>, kind: u16, index: Option<u16>, value: &[u8]) -> Result<()> {
    out.extend(kind.to_be_bytes());
    out.extend(u16::try_from(value.len())?.to_be_bytes());
    if let Some(index) = index {
        out.extend(index.to_be_bytes());
    }
    out.extend_from_slice(value);
    Ok(())
}

pub fn initiation(name: &str, description: &str) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    tlv(&mut body, tlv_type::SYS_NAME, None, name.as_bytes())?;
    tlv(&mut body, tlv_type::SYS_DESCR, None, description.as_bytes())?;
    frame(message::INITIATION, None, &body)
}

pub fn peer_up(
    peer: &Peer,
    local: IpAddr,
    local_port: u16,
    remote_port: u16,
    sent: &[u8],
    received: &[u8],
    vrf: Option<&str>,
) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    address(&mut body, local);
    body.extend(local_port.to_be_bytes());
    body.extend(remote_port.to_be_bytes());
    body.extend_from_slice(sent);
    body.extend_from_slice(received);
    if let Some(name) = vrf {
        tlv(&mut body, tlv_type::PEER_VRF_NAME, None, name.as_bytes())?;
    }
    frame(message::PEER_UP, Some(peer), &body)
}

/// The tuple fields are TLV kind, raw index (including the group bit) and value.
pub fn route_monitoring(peer: &Peer, fields: &[(u16, u16, &[u8])]) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    for &(kind, index, value) in fields {
        tlv(&mut body, kind, Some(index), value)?;
    }
    frame(message::ROUTE_MONITORING, Some(peer), &body)
}

pub struct RibCount {
    pub kind: u16,
    pub family: Option<netnexus_bgp_codec::AddressFamily>,
    pub value: u64,
}

pub fn statistics(peer: &Peer, counts: &[RibCount]) -> Result<Vec<u8>> {
    let mut records = u32::try_from(counts.len())?.to_be_bytes().to_vec();
    for count in counts {
        let mut payload = Vec::new();
        if let Some(family) = count.family {
            payload.extend(family.afi.to_be_bytes());
            payload.push(family.safi);
        }
        payload.extend(count.value.to_be_bytes());
        tlv(&mut records, count.kind, None, &payload)?;
    }
    let mut body = Vec::new();
    tlv(&mut body, tlv_type::STATS, None, &records)?;
    frame(message::STATISTICS, Some(peer), &body)
}
