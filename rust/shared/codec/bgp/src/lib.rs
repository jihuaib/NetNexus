//! Typed BGP wire messages shared by sessions, route dumps and BMP monitoring.
//! Packet boundaries and negotiated ASN widths/Add-Path directions are explicit.
mod attributes;
mod community;
mod detail;
mod family;
mod nlri;
mod open;
mod special;
mod subset;
mod tunnel;
mod update;

use anyhow::{bail, ensure, Result};
use netnexus_wire::{number, word};
use serde::Serialize;

pub use attributes::{
    decode_attributes, encode_attributes, next_hop, read_path, AsSegment, Attribute, AttributeRef,
    Attributes, Origin,
};
pub use community::{Administrator, ExtendedCommunity, TargetKind};
pub use detail::{
    distinguisher, tlv as read_tlv, Mdt, Mvpn, NlriDetail, Qp, Reporter, Unreachability,
};
pub use family::AddressFamily;
pub use nlri::{decode_nlri, encode_nlri, MissingLabel, Nlri};
pub use open::{read_parameter, Capability, Context, Negotiated, Open};
pub use special::{descriptor_name, ls_tlv, LinkState, SrPolicy};
pub use subset::{decode_update, AsPath, DecodeContext, Ipv4Prefix, PathAttributes, Update};
pub use tunnel::{route_target, Field as TunnelField, TunnelEncapsulation, TunnelTlv};
pub use update::{encode_updates, BgpUpdate, UpdateSections};

pub const HEADER_LEN: usize = 19;
pub const MAX_LEN: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::large_enum_variant)] // A stream of messages is predominantly UPDATEs.
pub enum Message {
    Open(Open),
    Update(BgpUpdate),
    Notification {
        code: u8,
        subcode: u8,
        data: Vec<u8>,
    },
    Keepalive,
    RouteRefresh(AddressFamily),
}

/// Accept a header or a prefix of a receive buffer containing at least one header.
pub fn frame_length(header: &[u8]) -> Result<usize> {
    let length = monitored_frame_length(header)?;
    ensure!(length <= MAX_LEN, "BGP message exceeds {MAX_LEN} bytes");
    Ok(length)
}

/// BMP reports come from other speakers, which may emit extended UPDATEs.
/// This does not advertise extended-message capability to native BGP peers.
pub fn monitored_frame_length(mut header: &[u8]) -> Result<usize> {
    ensure!(
        number::<16>(&mut header)? == [255; 16],
        "invalid BGP marker"
    );
    let length = word(&mut header)?;
    let [kind] = number(&mut header)?;
    let min = match kind {
        1 => 29,
        2 => 23,
        3 => 21,
        4 => HEADER_LEN,
        5 => 23,
        _ => bail!("invalid BGP message type {kind}"),
    };
    ensure!(
        length >= min && (kind == 2 || length <= MAX_LEN) && (kind != 4 || length == min),
        "invalid BGP message length {length}"
    );
    Ok(length)
}

pub fn decode_message(bytes: &[u8], ctx: &Context) -> Result<Message> {
    ensure!(
        frame_length(bytes)? == bytes.len(),
        "BGP message length mismatch"
    );
    let mut payload = &bytes[HEADER_LEN..];
    Ok(match bytes[18] {
        1 => Message::Open(Open::decode(payload)?),
        2 => Message::Update(update::decode(payload, ctx, update::Mode::Speaker)?),
        3 => {
            let [code, subcode] = number(&mut payload)?;
            Message::Notification {
                code,
                subcode,
                data: payload.to_vec(),
            }
        }
        4 => Message::Keepalive,
        5 => {
            let afi = u16::from_be_bytes(number(&mut payload)?);
            let [_, safi] = number(&mut payload)?;
            Message::RouteRefresh(AddressFamily { afi, safi })
        }
        _ => bail!("invalid BGP message type"),
    })
}

/// BMP collectors may report a local route with no AS_PATH or ORIGIN. Keep that
/// distinction local to collection, without relaxing BGP speaker checks.
pub fn decode_monitored_update(
    bytes: &[u8],
    ctx: &Context,
    marked_add_path: bool,
) -> Result<BgpUpdate> {
    ensure!(
        monitored_frame_length(bytes)? == bytes.len() && bytes[18] == 2,
        "invalid embedded BGP UPDATE"
    );
    update::decode(
        &bytes[HEADER_LEN..],
        ctx,
        if marked_add_path {
            update::Mode::CollectorAddPath
        } else {
            update::Mode::Collector
        },
    )
}

fn frame(kind: u8, payload: &[u8]) -> Result<Vec<u8>> {
    let len = HEADER_LEN + payload.len();
    ensure!(len <= MAX_LEN, "BGP message exceeds {MAX_LEN} bytes");
    let mut result = Vec::with_capacity(len);
    result.extend([255; 16]);
    result.extend((len as u16).to_be_bytes());
    result.push(kind);
    result.extend_from_slice(payload);
    Ok(result)
}

pub fn encode_message(message: &Message, ctx: &Context) -> Result<Vec<u8>> {
    match message {
        Message::Open(open) => frame(1, &open.encode()?),
        Message::Update(update) => frame(2, &update::encode(update, ctx)?),
        Message::Notification {
            code,
            subcode,
            data,
        } => {
            let mut payload = vec![*code, *subcode];
            payload.extend_from_slice(data);
            frame(3, &payload)
        }
        Message::Keepalive => frame(4, &[]),
        Message::RouteRefresh(family) => frame(5, &family.with_reserved()),
    }
}
