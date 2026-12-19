use anyhow::{bail, ensure, Context, Result};
use netnexus_wire::{number, take, word};
use std::net::Ipv4Addr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Igp,
    Egp,
    Incomplete,
}

/// The current wire subset supports a single AS_SEQUENCE.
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

pub(super) fn decode(mut attrs: &[u8]) -> Result<PathAttributes> {
    let (mut path, mut hop, mut origin, mut local_pref) = (None, None, None, None);
    while !attrs.is_empty() {
        let [flags, code] = number(&mut attrs)?;
        let size = if flags & 0x10 != 0 {
            word(&mut attrs)?
        } else {
            usize::from(number::<1>(&mut attrs)?[0])
        };
        let mut attr = take(&mut attrs, size)?;
        match code {
            1 => {
                origin = Some(match attr {
                    [0] => Origin::Igp,
                    [1] => Origin::Egp,
                    [2] => Origin::Incomplete,
                    _ => bail!("invalid origin"),
                })
            }
            2 => {
                let [kind, count] = number(&mut attr)?;
                ensure!(
                    kind == 2 && attr.len() == usize::from(count) * 4,
                    "expected a single AS_SEQUENCE"
                );
                let mut sequence = Vec::with_capacity(usize::from(count));
                while !attr.is_empty() {
                    sequence.push(u32::from_be_bytes(number(&mut attr)?));
                }
                path = Some(AsPath { sequence });
            }
            3 if size == 4 => hop = Some(Ipv4Addr::from(number::<4>(&mut attr)?)),
            5 if size == 4 => local_pref = Some(u32::from_be_bytes(number(&mut attr)?)),
            _ => bail!("unsupported BGP attribute {code}"),
        }
    }
    Ok(PathAttributes {
        origin: origin.context("missing origin")?,
        as_path: path.context("missing AS path")?,
        next_hop: hop.context("missing next hop")?,
        local_pref,
    })
}
