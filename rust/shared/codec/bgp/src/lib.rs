//! Typed BGP wire messages shared by sessions, route dumps and BMP monitoring.
//! Packet boundaries and negotiated ASN widths/Add-Path directions are explicit.
mod attributes;
mod codes;
mod community;
mod detail;
mod family;
pub mod mrt;
mod nlri;
mod open;
mod route_codes;
mod special;
mod subset;
pub mod summary;
mod tunnel;
mod update;

use anyhow::{bail, ensure, Result};
use netnexus_wire::{number, word};
use serde::Serialize;

pub use attributes::{
    decode_attributes, encode_attributes, next_hop, read_path, AsSegment, Attribute, AttributeRef,
    Attributes, Origin,
};
pub use codes::*;
pub use community::{
    extended as extended_community, well_known, Administrator, ExtendedCommunity, TargetKind,
};
pub use detail::{
    distinguisher, tlv as read_tlv, Mdt, Mvpn, NlriDetail, Qp, Reporter, Unreachability,
};
pub use family::AddressFamily;
pub use nlri::{decode_nlri, encode_nlri, MissingLabel, Nlri};
pub use open::{read_parameter, Capability, Context, Negotiated, Open};
pub use route_codes::*;
pub use special::{descriptor_name, ls_tlv, Evpn, LinkState, SrPolicy};
pub use subset::{decode_update, AsPath, DecodeContext, Ipv4Prefix, PathAttributes, Update};
pub use tunnel::{
    route_target, Field as TunnelField, TunnelEncapsulation, TunnelTlv,
    EXTENDED_LENGTH_MIN as TUNNEL_EXTENDED_LENGTH_MIN, SR_POLICY as SR_POLICY_TUNNEL,
};
pub use update::{
    encode_monitored_update, encode_updates, BgpUpdate, MonitoredEncoding, UpdateSections,
};

pub const HEADER_LEN: usize = 19;
pub const MAX_LEN: usize = 4096;
/// A BMP collector can observe extended UPDATEs. The BGP length field
/// includes the header and is also the size of the BMP Message TLV value.
pub const MAX_MONITORED_UPDATE_LEN: usize = u16::MAX as usize;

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
    ensure!(number(&mut header)? == MARKER, "invalid BGP marker");
    let length = word(&mut header)?;
    let [kind] = number(&mut header)?;
    let min = match kind {
        message::OPEN => HEADER_LEN + OPEN_FIXED_LEN,
        message::UPDATE => HEADER_LEN + UPDATE_FIXED_LEN,
        message::NOTIFICATION => HEADER_LEN + NOTIFICATION_FIXED_LEN,
        message::KEEPALIVE => HEADER_LEN,
        message::ROUTE_REFRESH => HEADER_LEN + REFRESH_FIXED_LEN,
        _ => bail!("invalid BGP message type {kind}"),
    };
    ensure!(
        length >= min
            && (kind == message::UPDATE || length <= MAX_LEN)
            && (kind != message::KEEPALIVE || length == min),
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
    Ok(match bytes[TYPE_OFFSET] {
        message::OPEN => Message::Open(Open::decode(payload)?),
        message::UPDATE => Message::Update(update::decode(payload, ctx, update::Mode::Speaker)?),
        message::NOTIFICATION => {
            let [code, subcode] = number(&mut payload)?;
            Message::Notification {
                code,
                subcode,
                data: payload.to_vec(),
            }
        }
        message::KEEPALIVE => Message::Keepalive,
        message::ROUTE_REFRESH => {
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
        monitored_frame_length(bytes)? == bytes.len() && bytes[TYPE_OFFSET] == message::UPDATE,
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
    frame_with_limit(kind, payload, MAX_LEN)
}

fn frame_with_limit(kind: u8, payload: &[u8], limit: usize) -> Result<Vec<u8>> {
    let len = HEADER_LEN + payload.len();
    ensure!(len <= limit, "BGP message exceeds {limit} bytes");
    let mut result = Vec::with_capacity(len);
    result.extend(MARKER);
    result.extend((len as u16).to_be_bytes());
    result.push(kind);
    result.extend_from_slice(payload);
    Ok(result)
}

pub fn encode_message(message: &Message, ctx: &Context) -> Result<Vec<u8>> {
    match message {
        Message::Open(open) => frame(message::OPEN, &open.encode()?),
        Message::Update(update) => frame(message::UPDATE, &update::encode(update, ctx)?),
        Message::Notification {
            code,
            subcode,
            data,
        } => {
            let mut payload = vec![*code, *subcode];
            payload.extend_from_slice(data);
            frame(message::NOTIFICATION, &payload)
        }
        Message::Keepalive => frame(message::KEEPALIVE, &[]),
        Message::RouteRefresh(family) => frame(message::ROUTE_REFRESH, &family.with_reserved()),
    }
}
