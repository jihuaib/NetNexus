use crate::{Attribute, ExtendedCommunity, TargetKind};
use anyhow::{ensure, Result};
use netnexus_wire::{number, take, word};
use serde::Serialize;
use std::net::Ipv6Addr;

pub fn route_target(raw: &[u8; crate::extended_community::LEN]) -> Option<String> {
    match ExtendedCommunity::from(*raw) {
        ExtendedCommunity::Target {
            kind: TargetKind::RouteTarget,
            administrator,
            local,
        } => Some(format!("RT {administrator}:{local}")),
        _ => None,
    }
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

pub const EXTENDED_LENGTH_MIN: u16 = 128;

pub const SR_POLICY: u16 = 15;
const SEGMENT_LIST: u16 = 128;
const PREFERENCE: u16 = 12;
const BINDING_SID: u16 = 13;
const SRV6_BINDING_SID: u16 = 20;
const CANDIDATE_PATH_NAME: u16 = 129;
const POLICY_NAME: u16 = 130;
const WEIGHT: u16 = 9;
const SEGMENT_TYPE_A: u16 = 1;
const SEGMENT_TYPE_B: u16 = 13;
const FLAGS_RESERVED_LEN: usize = 2;
const NUMBER_LEN: usize = FLAGS_RESERVED_LEN + size_of::<u32>();
const SID_LEN: usize = FLAGS_RESERVED_LEN + crate::IPV6_LEN;
const EXTENDED_SID_LEN: usize = SID_LEN + 8;
const MPLS_LABEL_SHIFT: u32 = 12;

fn decode(mut bytes: &[u8], level: Level) -> Result<Vec<TunnelTlv>> {
    let mut items = vec![];
    while !bytes.is_empty() {
        let kind = if level == Level::Tunnel {
            u16::from_be_bytes(number(&mut bytes)?)
        } else {
            u16::from(number::<1>(&mut bytes)?[0])
        };
        let length =
            if level == Level::Tunnel || (level == Level::Policy && kind >= EXTENDED_LENGTH_MIN) {
                word(&mut bytes)?
            } else {
                usize::from(number::<1>(&mut bytes)?[0])
            };
        let mut data = take(&mut bytes, length)?;
        let mut sub_tlvs = vec![];
        let (name, value) = match (level, kind) {
            (Level::Tunnel, SR_POLICY) => {
                sub_tlvs = decode(data, Level::Policy)?;
                ("SR Policy", Field::Empty)
            }
            (Level::Policy, SEGMENT_LIST) => {
                take(&mut data, 1)?;
                sub_tlvs = decode(data, Level::List)?;
                ("Segment List", Field::Empty)
            }
            (Level::List, WEIGHT) | (Level::Policy, PREFERENCE) => {
                ensure!(length == NUMBER_LEN, "invalid weight or preference");
                take(&mut data, FLAGS_RESERVED_LEN)?;
                (
                    if kind == WEIGHT {
                        "Weight"
                    } else {
                        "Preference"
                    },
                    Field::Number(u32::from_be_bytes(number(&mut data)?)),
                )
            }
            (Level::List, SEGMENT_TYPE_A) | (Level::Policy, BINDING_SID)
                if length == NUMBER_LEN =>
            {
                take(&mut data, FLAGS_RESERVED_LEN)?;
                (
                    if kind == SEGMENT_TYPE_A {
                        "Segment Type A"
                    } else {
                        "Binding SID"
                    },
                    Field::Number(u32::from_be_bytes(number(&mut data)?) >> MPLS_LABEL_SHIFT),
                )
            }
            (Level::List, SEGMENT_TYPE_B) | (Level::Policy, BINDING_SID | SRV6_BINDING_SID)
                if matches!(length, SID_LEN | EXTENDED_SID_LEN) =>
            {
                take(&mut data, FLAGS_RESERVED_LEN)?;
                (
                    if level == Level::List {
                        "Segment Type B"
                    } else {
                        "SRv6 Binding SID"
                    },
                    Field::Sid(Ipv6Addr::from(number::<{ crate::IPV6_LEN }>(&mut data)?)),
                )
            }
            (Level::Policy, CANDIDATE_PATH_NAME | POLICY_NAME) => {
                take(&mut data, 1)?;
                (
                    if kind == CANDIDATE_PATH_NAME {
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
        if self.code != crate::attr::TUNNEL_ENCAP {
            return None;
        }
        let tlvs = decode(&self.value, Level::Tunnel).unwrap_or_default();
        Some(TunnelEncapsulation {
            valid: !tlvs.is_empty(),
            tlvs,
        })
    }
}
