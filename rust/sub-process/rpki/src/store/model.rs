//! Typed payloads shared by the cache, the serial history and the RTR codec.
use crate::rtr::wire::SKI_BYTES;
use std::net::IpAddr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Roa {
    pub ip: IpAddr,
    pub mask: u8,
    pub max_length: u8,
    pub asn: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouterKey {
    pub ski: [u8; SKI_BYTES],
    pub spki: Vec<u8>,
    pub asn: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Aspa {
    pub customer_asn: u32,
    pub provider_asns: Vec<u32>,
    pub afi_flags: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    Roa(Roa),
    RouterKey(RouterKey),
    Aspa(Aspa),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Delta {
    Announce(Record),
    Withdraw(Record),
    Replace(Aspa, Aspa),
}
