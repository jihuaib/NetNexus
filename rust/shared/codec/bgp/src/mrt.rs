//! MRT common record framing and the original TABLE_DUMP wire layout.
use crate::{afi, attr, attr_flags, attributes, Attributes, Context, Nlri};
use anyhow::{ensure, Result};
use std::net::IpAddr;

pub const HEADER_BYTES: usize = size_of::<u32>() * 2 + size_of::<u16>() * 2;
pub const VIEW_AND_SEQUENCE_BYTES: usize = 2 * size_of::<u16>();
pub const TABLE_DUMP: u16 = 12;
pub const TABLE_DUMP_V2: u16 = 13;
pub const VALID: u8 = 1;

pub fn record(
    out: &mut Vec<u8>,
    timestamp: u32,
    kind: u16,
    subtype: u16,
    data: &[u8],
) -> Result<()> {
    let len = u32::try_from(data.len())?;
    out.extend(timestamp.to_be_bytes());
    out.extend(kind.to_be_bytes());
    out.extend(subtype.to_be_bytes());
    out.extend(len.to_be_bytes());
    out.extend_from_slice(data);
    Ok(())
}

pub struct TableDump {
    pub view: u16,
    pub sequence: u16,
    pub network: IpAddr,
    pub mask: u8,
    pub status: u8,
    pub originated: u32,
    pub peer: IpAddr,
    pub peer_as: u16,
    pub attributes: Attributes,
}

fn address(out: &mut Vec<u8>, ip: IpAddr) {
    match ip {
        IpAddr::V4(addr) => out.extend(addr.octets()),
        IpAddr::V6(addr) => out.extend(addr.octets()),
    }
}

impl TableDump {
    pub fn append(&self, out: &mut Vec<u8>, timestamp: u32) -> Result<()> {
        let network = Nlri::ip(self.network, self.mask)?;
        ensure!(
            network.prefix == Some((self.network, self.mask)),
            "non-network TABLE_DUMP prefix"
        );
        ensure!(
            self.peer.is_ipv4() == self.network.is_ipv4(),
            "TABLE_DUMP peer family mismatch"
        );
        let mut body = self.view.to_be_bytes().to_vec();
        body.extend(self.sequence.to_be_bytes());
        address(&mut body, self.network);
        body.extend([self.mask, self.status]);
        body.extend(self.originated.to_be_bytes());
        address(&mut body, self.peer);
        body.extend(self.peer_as.to_be_bytes());
        // The original TABLE_DUMP stores two-octet ASNs. Its IPv6 subtype can
        // carry a 16-byte type-3 NEXT_HOP, unlike native session UPDATEs.
        let context = Context {
            four_octet_asns: false,
            ..Default::default()
        };
        let mut attrs = attributes::encode(&self.attributes, &context, true)?;
        if let Some(IpAddr::V6(next)) = self.attributes.next_hop {
            attributes::put(
                &mut attrs,
                attr_flags::TRANSITIVE,
                attr::NEXT_HOP,
                &next.octets(),
            )?;
        }
        body.extend(u16::try_from(attrs.len())?.to_be_bytes());
        body.extend(attrs);
        let subtype = if self.network.is_ipv4() {
            afi::IPV4
        } else {
            afi::IPV6
        };
        record(out, timestamp, TABLE_DUMP, subtype, &body)
    }
}
