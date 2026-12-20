use crate::{
    attr, attr_flags, attributes, decode_nlri, encode_nlri, frame, message, safi, AddressFamily,
    Attributes, Context, Nlri, AFI_SAFI_LEN, HEADER_LEN, MAX_LEN, RD_LEN, UPDATE_FIXED_LEN,
};
use anyhow::{ensure, Result};
use netnexus_wire::{number, take, word};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

const MP_REACH_RESERVED: u8 = 0;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BgpUpdate {
    pub announced: Vec<Nlri>,
    pub withdrawn: Vec<Nlri>,
    pub attributes: Attributes,
    pub eor: Option<AddressFamily>,
    /// Force MP encoding for IPv4 unicast when the next hop is also IPv4.
    pub mp_reach: bool,
    /// When both classic and MP routes occur, next_hop holds the classic hop.
    pub mp_next_hop: Option<IpAddr>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Speaker,
    Collector,
    CollectorAddPath,
    PlainIpv4,
}

fn read_list(
    mut bytes: &[u8],
    family: AddressFamily,
    ctx: &Context,
    mode: Mode,
    out: &mut Vec<Nlri>,
) -> Result<()> {
    let override_ctx;
    let ctx = if mode == Mode::CollectorAddPath {
        override_ctx = Context {
            four_octet_asns: ctx.four_octet_asns,
            add_path: vec![family],
        };
        &override_ctx
    } else {
        ctx
    };
    while !bytes.is_empty() {
        out.push(decode_nlri(&mut bytes, family, ctx)?);
    }
    Ok(())
}

/// The three bounded regions of an UPDATE body. Packet inspection needs the
/// original section lengths and attribute order, even for non-routable records.
pub struct UpdateSections<'a> {
    pub withdrawn: &'a [u8],
    pub attributes: &'a [u8],
    pub announced: &'a [u8],
}

impl<'a> UpdateSections<'a> {
    pub fn read(input: &'a [u8]) -> Result<Self> {
        Self::split(input, |err, _| err.into())
    }

    /// Packet tools need to identify the section that broke the frame boundary.
    pub fn inspect(input: &'a [u8]) -> Result<Self> {
        Self::split(input, |err, section| {
            anyhow::Error::from(err).context(format!("BGP UPDATE {section} length is inconsistent"))
        })
    }

    fn split(
        mut input: &'a [u8],
        error: impl Fn(std::io::Error, &str) -> anyhow::Error,
    ) -> Result<Self> {
        let withdrawn_error = |err| error(err, "withdrawn routes");
        let len = word(&mut input).map_err(withdrawn_error)?;
        let withdrawn = take(&mut input, len).map_err(withdrawn_error)?;
        let len = word(&mut input).map_err(withdrawn_error)?;
        let attributes = take(&mut input, len).map_err(|e| error(e, "path attribute"))?;
        Ok(Self {
            withdrawn,
            attributes,
            announced: input,
        })
    }
}

pub(crate) fn decode(input: &[u8], ctx: &Context, mode: Mode) -> Result<BgpUpdate> {
    let mut update = BgpUpdate::default();
    let ipv4 = AddressFamily::IPV4_UNICAST;
    let sections = UpdateSections::read(input)?;
    read_list(sections.withdrawn, ipv4, ctx, mode, &mut update.withdrawn)?;
    let input = sections.announced;
    let decoded = attributes::decode(sections.attributes, ctx)?;
    if mode == Mode::PlainIpv4 {
        ensure!(
            (1..=u8::MAX).all(|code| matches!(
                code,
                attr::ORIGIN | attr::AS_PATH | attr::NEXT_HOP | attr::LOCAL_PREF
            ) || !decoded.has(code))
                && !decoded.has(0),
            "unsupported BGP attribute"
        );
    }
    let has_path = decoded.has(attr::AS_PATH);
    update.attributes = decoded.attrs;
    if sections.attributes.is_empty() && input.is_empty() && update.withdrawn.is_empty() {
        update.eor = Some(ipv4);
    }
    if !input.is_empty() {
        ensure!(update.attributes.next_hop.is_some(), "missing NEXT_HOP");
        read_list(input, ipv4, ctx, mode, &mut update.announced)?;
    }
    if let Some(mut mp) = decoded.reach {
        update.mp_reach = true;
        let family = AddressFamily::read(&mut mp)?;
        let [size] = number(&mut mp)?;
        let (hop, local) = attributes::next_hop(take(&mut mp, usize::from(size))?)?;
        let [_reserved] = number(&mut mp)?;
        if input.is_empty() {
            update.attributes.next_hop = hop;
        }
        update.attributes.link_local = local;
        update.mp_next_hop = hop;
        read_list(mp, family, ctx, mode, &mut update.announced)?;
    }
    if let Some(mut mp) = decoded.unreach {
        let family = AddressFamily::read(&mut mp)?;
        if mp.is_empty()
            && decoded.reach.is_none()
            && input.is_empty()
            && update.withdrawn.is_empty()
        {
            update.eor = Some(family);
        }
        read_list(mp, family, ctx, mode, &mut update.withdrawn)?;
    }
    if !update.announced.is_empty() && matches!(mode, Mode::Speaker | Mode::PlainIpv4) {
        ensure!(
            update.attributes.origin.is_some() && has_path,
            "missing ORIGIN or AS_PATH"
        );
    }
    Ok(update)
}

fn hop_bytes(attrs: &Attributes, family: AddressFamily) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if let Some(hop) = attrs.next_hop {
        let vpn = matches!(family.safi, safi::VPN_UNICAST | safi::VPN_MULTICAST);
        if vpn {
            bytes.extend([0; RD_LEN]);
        }
        match hop {
            IpAddr::V4(addr) => bytes.extend(addr.octets()),
            IpAddr::V6(addr) => {
                bytes.extend(addr.octets());
                if let Some(local) = attrs.link_local {
                    if vpn {
                        bytes.extend([0; RD_LEN]);
                    }
                    bytes.extend(local.octets());
                }
            }
        }
    } else {
        ensure!(
            matches!(
                family.safi,
                safi::UNREACHABILITY
                    | safi::MVPN
                    | safi::QP
                    | safi::FLOWSPEC
                    | safi::VPN_FLOWSPEC
                    | safi::LINK_STATE
                    | safi::LINK_STATE_VPN
            ),
            "missing next hop"
        );
    }
    Ok(bytes)
}

fn emit(withdrawn: &[u8], attrs: &[u8], announced: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    out.extend(u16::try_from(withdrawn.len())?.to_be_bytes());
    out.extend_from_slice(withdrawn);
    out.extend(u16::try_from(attrs.len())?.to_be_bytes());
    out.extend_from_slice(attrs);
    out.extend_from_slice(announced);
    Ok(out)
}

/// Preserve a monitored speaker's attribute order and length encoding when
/// reproducing an UPDATE. Native session encoding retains the normal defaults.
#[derive(Clone, Copy, Debug, Default)]
pub struct MonitoredEncoding {
    pub origin_before_mp_reach: bool,
    pub extended_mp_unreach: bool,
}

struct Encoder {
    family: AddressFamily,
    mp: bool,
    common: Vec<u8>,
    reach: Vec<u8>,
    layout: MonitoredEncoding,
}
impl Encoder {
    fn new(update: &BgpUpdate, ctx: &Context) -> Result<Self> {
        let family = update
            .announced
            .first()
            .or(update.withdrawn.first())
            .map(|n| n.family)
            .or(update.eor)
            .unwrap_or_default();
        let attrs = &update.attributes;
        let mp = update.mp_reach
            || family != AddressFamily::IPV4_UNICAST
            || matches!(attrs.next_hop, Some(IpAddr::V6(_)));
        let mut common = Vec::new();
        let mut reach = Vec::new();
        if !update.announced.is_empty() {
            ensure!(attrs.origin.is_some(), "missing ORIGIN");
            common = attributes::encode(attrs, ctx, !mp)?;
            if mp {
                let hop = hop_bytes(attrs, family)?;
                reach.extend(family.bytes());
                reach.push(u8::try_from(hop.len())?);
                reach.extend(hop);
                reach.push(MP_REACH_RESERVED);
            } else {
                ensure!(attrs.next_hop.is_some(), "missing NEXT_HOP");
            }
        }
        ensure!(
            update.eor.is_none() || (update.announced.is_empty() && update.withdrawn.is_empty()),
            "non-empty End-of-RIB"
        );
        Ok(Self {
            family,
            mp,
            common,
            reach,
            layout: MonitoredEncoding::default(),
        })
    }
    fn build(&self, withdrawn: &[u8], announced: &[u8]) -> Result<Vec<u8>> {
        let mut attrs = Vec::new();
        if self.mp {
            if !announced.is_empty() {
                let mut val = self.reach.clone();
                val.extend_from_slice(announced);
                let mut common = self.common.as_slice();
                if self.layout.origin_before_mp_reach {
                    // attributes::encode emits ORIGIN first for announcements.
                    let origin = crate::AttributeRef::read(&mut common)?;
                    ensure!(origin.code == attr::ORIGIN, "missing ORIGIN");
                    attrs.extend_from_slice(&self.common[..self.common.len() - common.len()]);
                }
                attributes::put(&mut attrs, attr_flags::OPTIONAL, attr::MP_REACH, &val)?;
                attrs.extend_from_slice(common);
            }
            if !withdrawn.is_empty() || announced.is_empty() {
                let mut val = self.family.bytes().to_vec();
                val.extend_from_slice(withdrawn);
                let flags = if self.layout.extended_mp_unreach {
                    attr_flags::OPTIONAL | attr_flags::EXTENDED_LENGTH
                } else {
                    attr_flags::OPTIONAL
                };
                attributes::put(&mut attrs, flags, attr::MP_UNREACH, &val)?;
            }
            emit(&[], &attrs, &[])
        } else {
            if !announced.is_empty() {
                attrs.extend_from_slice(&self.common);
            }
            emit(withdrawn, &attrs, announced)
        }
    }
    fn route(&self, nlri: &Nlri, ctx: &Context, withdraw: bool) -> Result<Vec<u8>> {
        ensure!(
            nlri.family == self.family,
            "cannot encode multiple families in one batch"
        );
        ensure!(
            withdraw
                || !matches!(
                    self.family.safi,
                    safi::LABELED_UNICAST | safi::VPN_UNICAST | safi::VPN_MULTICAST
                )
                || !nlri.labels.is_empty(),
            "missing MPLS label"
        );
        encode_nlri(nlri, ctx)
    }
}

pub(crate) fn encode(update: &BgpUpdate, ctx: &Context) -> Result<Vec<u8>> {
    encode_payload(update, ctx, MonitoredEncoding::default())
}

/// Encode one complete UPDATE for an embedded BMP report. The reporting peer
/// may have negotiated extended messages. Never split or truncate the batch.
pub fn encode_monitored_update(
    update: &BgpUpdate,
    ctx: &Context,
    layout: MonitoredEncoding,
) -> Result<Vec<u8>> {
    let payload = encode_payload(update, ctx, layout)?;
    crate::frame_with_limit(message::UPDATE, &payload, crate::MAX_MONITORED_UPDATE_LEN)
}

fn encode_payload(update: &BgpUpdate, ctx: &Context, layout: MonitoredEncoding) -> Result<Vec<u8>> {
    let mut encoder = Encoder::new(update, ctx)?;
    encoder.layout = layout;
    let mut withdrawn = Vec::new();
    let mut announced = Vec::new();
    for route in &update.withdrawn {
        withdrawn.extend(encoder.route(route, ctx, true)?);
    }
    for route in &update.announced {
        announced.extend(encoder.route(route, ctx, false)?);
    }
    encoder.build(&withdrawn, &announced)
}

/// Split a single-family update into bounded messages. Withdrawals precede
/// announcements, so replacements survive even across a frame boundary.
pub fn encode_updates(update: &BgpUpdate, ctx: &Context) -> Result<Vec<Vec<u8>>> {
    let encoder = Encoder::new(update, ctx)?;
    let mut frames = Vec::new();
    for (routes, withdraw) in [(&update.withdrawn, true), (&update.announced, false)] {
        // Reserve the longer attribute header even for a short final batch.
        const EXTENDED_ATTRIBUTE_HEADER_LEN: usize = 4;
        let overhead = HEADER_LEN
            + UPDATE_FIXED_LEN
            + if withdraw { 0 } else { encoder.common.len() }
            + if !encoder.mp {
                0
            } else if withdraw {
                EXTENDED_ATTRIBUTE_HEADER_LEN + AFI_SAFI_LEN
            } else {
                EXTENDED_ATTRIBUTE_HEADER_LEN + encoder.reach.len()
            };
        let flush = |buf: &[u8]| -> Result<Vec<u8>> {
            let payload = if withdraw {
                encoder.build(buf, &[])?
            } else {
                encoder.build(&[], buf)?
            };
            frame(message::UPDATE, &payload)
        };
        let mut buf = vec![];
        for route in routes {
            let next = encoder.route(route, ctx, withdraw)?;
            ensure!(
                overhead + next.len() <= MAX_LEN,
                "NLRI and path attributes exceed maximum BGP message size"
            );
            if overhead + buf.len() + next.len() > MAX_LEN {
                frames.push(flush(&buf)?);
                buf.clear();
            }
            buf.extend(next);
        }
        if !buf.is_empty() {
            frames.push(flush(&buf)?);
        }
    }
    if frames.is_empty() {
        frames.push(frame(message::UPDATE, &encoder.build(&[], &[])?)?);
    }
    Ok(frames)
}
