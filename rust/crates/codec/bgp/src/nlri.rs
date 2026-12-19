use anyhow::{ensure, Result};
use netnexus_wire::{number, take};
use std::net::Ipv4Addr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ipv4Prefix {
    pub network: Ipv4Addr,
    pub length: u8,
}

pub(super) fn decode_prefix(input: &mut &[u8]) -> Result<Ipv4Prefix> {
    let [length] = number(input)?;
    ensure!(length <= 32, "invalid IPv4 mask");
    let mut address = [0; 4];
    let bytes = usize::from(length).div_ceil(8);
    address[..bytes].copy_from_slice(take(input, bytes)?);
    let mask = u32::MAX
        .checked_shl(32 - u32::from(length))
        .unwrap_or_default();
    Ok(Ipv4Prefix {
        network: Ipv4Addr::from(u32::from_be_bytes(address) & mask),
        length,
    })
}
