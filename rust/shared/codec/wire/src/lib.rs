//! Bounded reads for nested network messages. Failed reads leave the input untouched.
pub mod network;

use std::io::{ErrorKind, Result};

pub fn take<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8]> {
    let (field, rest) = input
        .split_at_checked(len)
        .ok_or(ErrorKind::UnexpectedEof)?;
    *input = rest;
    Ok(field)
}

pub fn number<const N: usize>(input: &mut &[u8]) -> Result<[u8; N]> {
    let (field, rest) = input
        .split_first_chunk::<N>()
        .ok_or(ErrorKind::UnexpectedEof)?;
    *input = rest;
    Ok(*field)
}

/// Two-octet network-order lengths and type codes.
pub fn word(input: &mut &[u8]) -> Result<usize> {
    Ok(usize::from(u16::from_be_bytes(number(input)?)))
}
