use anyhow::{ensure, Result};
use netnexus_bgp_codec as bgp;
use netnexus_wire::{number, take, word};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tlv {
    pub kind: u16,
    pub index: Option<u16>,
    pub group: bool,
    pub enterprise: Option<u32>,
    pub value: Vec<u8>,
}
impl Tlv {
    pub(super) fn standard(&self, kind: u16) -> bool {
        self.enterprise.is_none() && self.kind == kind
    }
}

#[derive(Clone, Copy)]
enum Layout {
    Plain,
    Indexed,
    CommonIndexed,
    Counter,
}

fn parse(mut input: &[u8], layout: Layout) -> Result<Vec<Tlv>> {
    let mut tlvs = Vec::new();
    while !input.is_empty() {
        let raw = u16::from_be_bytes(number(&mut input)?);
        let len = word(&mut input)?;
        let indexed = matches!(layout, Layout::Indexed)
            || (matches!(layout, Layout::CommonIndexed) && (1..=3).contains(&raw));
        let index = if indexed {
            Some(u16::from_be_bytes(number(&mut input)?))
        } else {
            None
        };
        let mut value = take(&mut input, len)?;
        let vendor = raw & 0x8000 != 0 && !matches!(layout, Layout::Counter);
        let enterprise = if vendor {
            Some(u32::from_be_bytes(number(&mut value)?))
        } else {
            None
        };
        tlvs.push(Tlv {
            kind: if vendor { raw & 0x7fff } else { raw },
            group: index.is_some_and(|v| v & 0x8000 != 0),
            index: index.map(|v| v & 0x7fff),
            enterprise,
            value: value.to_vec(),
        });
    }
    Ok(tlvs)
}

pub fn decode_tlvs(input: &[u8], indexed: bool) -> Result<Vec<Tlv>> {
    parse(
        input,
        if indexed {
            Layout::Indexed
        } else {
            Layout::Plain
        },
    )
}

pub(super) fn peer_up(input: &[u8], version: u8) -> Result<Vec<Tlv>> {
    match parse(input, Layout::Plain) {
        Err(_) if version == 4 && input.starts_with(&[0, 1, 0, 8, 0, 0]) => {
            let tlvs = parse(input, Layout::CommonIndexed)?;
            for tlv in &tlvs {
                if let Some(index) = tlv.index {
                    ensure!(index == 0 && !tlv.group, "invalid common TLV index");
                    let len = tlv.value.len();
                    ensure!(
                        matches!((tlv.kind, len), (1, 8) | (2, 1..) | (3, 8..=10)),
                        "invalid common TLV length"
                    );
                }
            }
            Ok(tlvs)
        }
        result => result,
    }
}

pub fn peer_down_tlvs(reason: u8, mut input: &[u8]) -> Result<Vec<Tlv>> {
    match reason {
        1 | 3 => {
            let size = bgp::frame_length(input)?;
            let packet = take(&mut input, size)?;
            ensure!(
                matches!(
                    bgp::decode_message(packet, &bgp::Context::default())?,
                    bgp::Message::Notification { .. }
                ),
                "expected BGP NOTIFICATION"
            );
        }
        2 => {
            take(&mut input, 2)?;
        }
        4..=6 => {}
        _ => return Ok(vec![]),
    }
    parse(input, Layout::Plain)
}

fn counters(mut input: &[u8]) -> Result<Vec<Tlv>> {
    let count = u32::from_be_bytes(number(&mut input)?) as usize;
    ensure!(count <= input.len() / 4, "truncated statistics report");
    let records = parse(input, Layout::Counter)?;
    ensure!(records.len() == count, "invalid statistics record count");
    Ok(records)
}

pub(super) fn statistics(input: &[u8], version: u8, outer: &mut Vec<Tlv>) -> Result<Vec<Tlv>> {
    if version == 4 {
        if let Ok(tlvs) = parse(input, Layout::Plain) {
            if let Some(stats) = tlvs.iter().find(|t| t.standard(1)) {
                if let Ok(records) = counters(&stats.value) {
                    *outer = tlvs;
                    return Ok(records);
                }
            }
        }
    }
    // v3 and v4 draft-19 carry the count and counter records directly.
    counters(input)
}
