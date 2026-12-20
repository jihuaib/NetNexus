//! Narrow IPv4 interface for callers that only accept plain AS_SEQUENCE routes.
use crate::{frame_length, update, AddressFamily, Context, Origin, HEADER_LEN};
use anyhow::{bail, ensure, Context as _, Result};
use std::net::{IpAddr, Ipv4Addr};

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsPath {
    pub sequence: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathAttributes {
    pub origin: Origin,
    pub as_path: AsPath,
    pub next_hop: Ipv4Addr,
    pub local_pref: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ipv4Prefix {
    pub network: Ipv4Addr,
    pub length: u8,
}

pub fn decode_update(input: &[u8], context: DecodeContext) -> Result<Update> {
    ensure!(
        context.family == AddressFamily::IPV4_UNICAST
            && context.four_octet_asns
            && !context.add_path,
        "expected IPv4 unicast with four-byte ASNs and no Add-Path"
    );
    ensure!(
        frame_length(input)? == input.len() && input[crate::TYPE_OFFSET] == crate::message::UPDATE,
        "expected UPDATE"
    );
    let update = update::decode(
        &input[HEADER_LEN..],
        &Context::default(),
        update::Mode::PlainIpv4,
    )?;
    let attrs = update.attributes;
    ensure!(
        update.withdrawn.is_empty() && !update.mp_reach && update.eor.is_none(),
        "unexpected withdrawals or MP attributes"
    );
    ensure!(
        attrs.segments.len() == 1 && attrs.segments[0].kind == crate::segment::SEQUENCE,
        "expected a single AS_SEQUENCE"
    );
    let Some(IpAddr::V4(next_hop)) = attrs.next_hop else {
        bail!("missing next hop")
    };
    let attributes = PathAttributes {
        origin: attrs.origin.context("missing origin")?,
        as_path: AsPath {
            sequence: attrs.as_path,
        },
        next_hop,
        local_pref: attrs.local_pref,
    };
    let mut announced = Vec::new();
    for route in update.announced {
        let Some((IpAddr::V4(network), length)) = route.prefix else {
            bail!("expected IPv4 prefix")
        };
        announced.push(Ipv4Prefix { network, length });
    }
    Ok(Update {
        attributes,
        announced,
    })
}
