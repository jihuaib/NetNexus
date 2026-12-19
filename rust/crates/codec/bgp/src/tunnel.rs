use crate::Attribute;
use anyhow::{ensure, Result};
use netnexus_wire::{number, take, word};
use serde::Serialize;
use std::net::{Ipv4Addr, Ipv6Addr};

pub fn route_target(raw: &[u8; 8]) -> Option<String> {
    let [kind, subtype, a, b, c, d, e, f] = *raw;
    if subtype != 2 {
        return None;
    }
    let local = u16::from_be_bytes([e, f]);
    Some(match kind {
        0 => format!(
            "RT {}:{}",
            u16::from_be_bytes([a, b]),
            u32::from_be_bytes([c, d, e, f])
        ),
        1 => format!("RT {}:{local}", Ipv4Addr::from([a, b, c, d])),
        2 => format!("RT {}:{local}", u32::from_be_bytes([a, b, c, d])),
        _ => return None,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct TunnelEncapsulation {
    pub valid: bool,
    pub tlvs: Vec<TunnelTlv>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelTlv {
    #[serde(rename = "type")]
    pub kind: u16,
    pub name: &'static str,
    pub length: usize,
    pub value: Field,
    pub sub_tlvs: Vec<TunnelTlv>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum Field {
    Number(u32),
    Sid(Ipv6Addr),
    Text(String),
    Raw(Vec<u8>),
    Empty,
}

#[derive(Copy, Clone, Eq, PartialEq)]
enum Level {
    Tunnel,
    Policy,
    List,
}

fn decode(mut bytes: &[u8], level: Level) -> Result<Vec<TunnelTlv>> {
    let mut items = vec![];
    while !bytes.is_empty() {
        let kind = if level == Level::Tunnel {
            u16::from_be_bytes(number(&mut bytes)?)
        } else {
            u16::from(number::<1>(&mut bytes)?[0])
        };
        let length = if level == Level::Tunnel || (level == Level::Policy && kind >= 128) {
            word(&mut bytes)?
        } else {
            usize::from(number::<1>(&mut bytes)?[0])
        };
        let mut data = take(&mut bytes, length)?;
        let mut sub_tlvs = vec![];
        let (name, value) = match (level, kind) {
            (Level::Tunnel, 15) => {
                sub_tlvs = decode(data, Level::Policy)?;
                ("SR Policy", Field::Empty)
            }
            (Level::Policy, 128) => {
                take(&mut data, 1)?;
                sub_tlvs = decode(data, Level::List)?;
                ("Segment List", Field::Empty)
            }
            (Level::List, 9) | (Level::Policy, 12) => {
                ensure!(length == 6, "invalid weight or preference");
                take(&mut data, 2)?;
                (
                    if kind == 9 { "Weight" } else { "Preference" },
                    Field::Number(u32::from_be_bytes(number(&mut data)?)),
                )
            }
            (Level::List, 1) | (Level::Policy, 13) if length == 6 => {
                take(&mut data, 2)?;
                (
                    if kind == 1 {
                        "Segment Type A"
                    } else {
                        "Binding SID"
                    },
                    Field::Number(u32::from_be_bytes(number(&mut data)?) >> 12),
                )
            }
            (Level::List, 13) | (Level::Policy, 13 | 20) if matches!(length, 18 | 26) => {
                take(&mut data, 2)?;
                (
                    if level == Level::List {
                        "Segment Type B"
                    } else {
                        "SRv6 Binding SID"
                    },
                    Field::Sid(Ipv6Addr::from(number::<16>(&mut data)?)),
                )
            }
            (Level::Policy, 129 | 130) => {
                take(&mut data, 1)?;
                (
                    if kind == 129 {
                        "Candidate Path Name"
                    } else {
                        "SR Policy Name"
                    },
                    Field::Text(String::from_utf8_lossy(data).into_owned()),
                )
            }
            _ => ("Unknown", Field::Raw(data.to_vec())),
        };
        items.push(TunnelTlv {
            kind,
            name,
            length,
            value,
            sub_tlvs,
        });
    }
    Ok(items)
}

impl Attribute {
    pub fn tunnel_encapsulation(&self) -> Option<TunnelEncapsulation> {
        if self.code != 23 {
            return None;
        }
        let tlvs = decode(&self.value, Level::Tunnel).unwrap_or_default();
        Some(TunnelEncapsulation {
            valid: !tlvs.is_empty(),
            tlvs,
        })
    }
}
