//! Shared BGP wire types and decoding. The caller supplies the negotiated context
//! for this direction of the session, whether the message arrived directly or in BMP.
mod attributes;
mod nlri;

use anyhow::{ensure, Result};
use netnexus_wire::{number, take, word};

pub use attributes::{AsPath, Origin, PathAttributes};
pub use nlri::Ipv4Prefix;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddressFamily {
    pub afi: u16,
    pub safi: u8,
}

impl AddressFamily {
    pub const IPV4_UNICAST: Self = Self { afi: 1, safi: 1 };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeContext {
    pub family: AddressFamily,
    pub four_octet_asns: bool,
    pub add_path: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub attributes: PathAttributes,
    pub announced: Vec<Ipv4Prefix>,
}

/// Decode exactly one complete BGP message, including the common header.
/// Unsupported negotiated formats are rejected before interpreting any NLRI.
pub fn decode_update(mut input: &[u8], context: DecodeContext) -> Result<Update> {
    ensure!(
        context.family == AddressFamily::IPV4_UNICAST
            && context.four_octet_asns
            && !context.add_path,
        "expected IPv4 unicast with four-byte ASNs and no Add-Path"
    );
    let length = input.len();
    ensure!(
        number::<16>(&mut input)? == [255; 16] && word(&mut input)? == length,
        "invalid BGP header"
    );
    ensure!(
        number::<1>(&mut input)? == [2] && word(&mut input)? == 0,
        "expected UPDATE with no withdrawals"
    );
    let attribute_length = word(&mut input)?;
    let attributes = attributes::decode(take(&mut input, attribute_length)?)?;
    let mut announced = Vec::new();
    while !input.is_empty() {
        announced.push(nlri::decode_prefix(&mut input)?);
    }
    Ok(Update {
        attributes,
        announced,
    })
}
