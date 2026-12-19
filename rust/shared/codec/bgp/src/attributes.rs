use crate::Context;
use anyhow::{bail, ensure, Result};
use netnexus_wire::{number, take, word};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Origin {
    Igp,
    Egp,
    Incomplete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsSegment {
    /// AS_SET, AS_SEQUENCE, AS_CONFED_SEQUENCE or AS_CONFED_SET.
    pub kind: u8,
    pub asns: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attribute {
    pub flags: u8,
    pub code: u8,
    pub value: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attributes {
    pub origin: Option<Origin>,
    /// Flat projection of the path. When supplied, segments take precedence.
    pub as_path: Vec<u32>,
    pub segments: Vec<AsSegment>,
    pub next_hop: Option<IpAddr>,
    pub link_local: Option<Ipv6Addr>,
    pub med: Option<u32>,
    pub local_pref: Option<u32>,
    pub atomic_aggregate: bool,
    pub aggregator: Option<(u32, Ipv4Addr)>,
    pub communities: Vec<u32>,
    pub originator_id: Option<Ipv4Addr>,
    pub cluster_list: Vec<Ipv4Addr>,
    pub extended_communities: Vec<[u8; 8]>,
    pub large_communities: Vec<[u32; 3]>,
    pub unknown: Vec<Attribute>,
}

fn read_asn(input: &mut &[u8], wide: bool) -> Result<u32> {
    Ok(if wide {
        u32::from_be_bytes(number(input)?)
    } else {
        u32::from(u16::from_be_bytes(number(input)?))
    })
}

pub fn read_path(mut input: &[u8], wide: bool) -> Result<Vec<AsSegment>> {
    let mut segments = Vec::new();
    while !input.is_empty() {
        let [kind, count] = number(&mut input)?;
        ensure!(
            (1..=4).contains(&kind) && count > 0,
            "invalid AS_PATH segment"
        );
        let mut asns = Vec::with_capacity(usize::from(count));
        for _ in 0..count {
            asns.push(read_asn(&mut input, wide)?);
        }
        segments.push(AsSegment { kind, asns });
    }
    Ok(segments)
}

fn path_len(path: &[AsSegment]) -> usize {
    path.iter()
        .map(|s| match s.kind {
            1 => 1,
            2 => s.asns.len(),
            _ => 0,
        })
        .sum()
}

// RFC 6793: retain the leading non-AS4 hops added by old speakers, counting
// a set as one hop and preserving adjacent confederation segments.
fn restore_path(path: &mut Vec<AsSegment>, suffix: Vec<AsSegment>) {
    if suffix.is_empty() || suffix.iter().any(|s| s.kind > 2) {
        return;
    }
    let Some(mut leading) = path_len(path).checked_sub(path_len(&suffix)) else {
        return;
    };
    let mut keep = 0;
    for seg in path.iter_mut() {
        if seg.kind <= 2 {
            if leading == 0 {
                break;
            }
            if seg.kind == 1 {
                leading -= 1;
            } else {
                seg.asns.truncate(leading);
                leading -= seg.asns.len();
            }
        }
        keep += 1;
    }
    path.truncate(keep);
    path.extend(suffix);
}

pub fn next_hop(mut input: &[u8]) -> Result<(Option<IpAddr>, Option<Ipv6Addr>)> {
    if matches!(input.len(), 12 | 24 | 40 | 48) {
        take(&mut input, 8)?;
    }
    let hop = match input.len() {
        0 => return Ok((None, None)),
        4 => Ipv4Addr::from(number::<4>(&mut input)?).into(),
        16 | 32 | 40 => Ipv6Addr::from(number::<16>(&mut input)?).into(),
        _ => bail!("invalid MP_REACH next hop length"),
    };
    if input.len() == 24 {
        take(&mut input, 8)?;
    }
    let local = if input.is_empty() {
        None
    } else {
        Some(Ipv6Addr::from(number::<16>(&mut input)?))
    };
    Ok((Some(hop), local))
}

#[derive(Default)]
pub(crate) struct Decoded<'a> {
    pub attrs: Attributes,
    pub reach: Option<&'a [u8]>,
    pub unreach: Option<&'a [u8]>,
    pub seen: [u64; 4],
}
impl Decoded<'_> {
    pub fn has(&self, code: u8) -> bool {
        self.seen[usize::from(code / 64)] & (1 << (code % 64)) != 0
    }
}

/// Borrowed attribute on the wire, before AS4 reconstruction or conversion
/// into the normalized Attributes model used by routing.
pub struct AttributeRef<'a> {
    pub flags: u8,
    pub code: u8,
    pub value: &'a [u8],
}

impl<'a> AttributeRef<'a> {
    pub fn read(input: &mut &'a [u8]) -> Result<Self> {
        let [flags, code] = number(input)?;
        let size = if flags & 0x10 != 0 {
            word(input)?
        } else {
            usize::from(number::<1>(input)?[0])
        };
        Ok(Self {
            flags,
            code,
            value: take(input, size)?,
        })
    }
}

pub(crate) fn decode<'a>(mut input: &'a [u8], ctx: &Context) -> Result<Decoded<'a>> {
    let mut result = Decoded::default();
    let mut as4 = Vec::new();
    let mut agg4 = None;
    while !input.is_empty() {
        let AttributeRef {
            flags,
            code,
            mut value,
        } = AttributeRef::read(&mut input)?;
        ensure!(!result.has(code), "duplicate BGP attribute {code}");
        result.seen[usize::from(code / 64)] |= 1 << (code % 64);
        let attrs = &mut result.attrs;
        match code {
            1 => {
                attrs.origin = Some(match number(&mut value)? {
                    [0] => Origin::Igp,
                    [1] => Origin::Egp,
                    [2] => Origin::Incomplete,
                    _ => bail!("invalid origin"),
                })
            }
            2 => {
                attrs.segments = read_path(value, ctx.four_octet_asns)?;
                continue;
            }
            3 => attrs.next_hop = Some(Ipv4Addr::from(number::<4>(&mut value)?).into()),
            4 => attrs.med = Some(u32::from_be_bytes(number(&mut value)?)),
            5 => attrs.local_pref = Some(u32::from_be_bytes(number(&mut value)?)),
            6 => attrs.atomic_aggregate = true,
            7 => {
                attrs.aggregator = Some((
                    read_asn(&mut value, ctx.four_octet_asns)?,
                    Ipv4Addr::from(number::<4>(&mut value)?),
                ))
            }
            8 => {
                while !value.is_empty() {
                    attrs
                        .communities
                        .push(u32::from_be_bytes(number(&mut value)?));
                }
            }
            9 => attrs.originator_id = Some(Ipv4Addr::from(number::<4>(&mut value)?)),
            10 => {
                while !value.is_empty() {
                    attrs
                        .cluster_list
                        .push(Ipv4Addr::from(number::<4>(&mut value)?));
                }
            }
            14 => {
                result.reach = Some(value);
                continue;
            }
            15 => {
                result.unreach = Some(value);
                continue;
            }
            16 => {
                while !value.is_empty() {
                    attrs.extended_communities.push(number(&mut value)?);
                }
            }
            17 => {
                if !ctx.four_octet_asns {
                    as4 = read_path(value, true)?;
                }
                continue;
            }
            18 => {
                agg4 = Some((
                    read_asn(&mut value, true)?,
                    Ipv4Addr::from(number::<4>(&mut value)?),
                ))
            }
            32 => {
                while !value.is_empty() {
                    attrs.large_communities.push([
                        u32::from_be_bytes(number(&mut value)?),
                        u32::from_be_bytes(number(&mut value)?),
                        u32::from_be_bytes(number(&mut value)?),
                    ]);
                }
            }
            _ => {
                attrs.unknown.push(Attribute {
                    flags,
                    code,
                    value: value.to_vec(),
                });
                continue;
            }
        }
        ensure!(value.is_empty(), "invalid length for BGP attribute {code}");
    }
    let attrs = &mut result.attrs;
    if !ctx.four_octet_asns {
        match (attrs.aggregator, agg4) {
            (Some((23456, _)), Some(agg)) => attrs.aggregator = Some(agg),
            (Some(_), Some(_)) => as4.clear(),
            _ => {}
        }
        restore_path(&mut attrs.segments, as4);
    }
    attrs.as_path = attrs
        .segments
        .iter()
        .flat_map(|s| s.asns.iter().copied())
        .collect();
    Ok(result)
}

/// Standalone attributes accept the abbreviated MP_REACH_NLRI used by MRT
/// TABLE_DUMP_V2 in addition to ordinary UPDATE attributes.
pub fn decode_attributes(input: &[u8], ctx: &Context) -> Result<Attributes> {
    let Decoded {
        mut attrs, reach, ..
    } = decode(input, ctx)?;
    if let Some(mut mp) = reach {
        if mp.first().map(|&n| usize::from(n) + 1) != Some(mp.len()) {
            take(&mut mp, 3)?;
        }
        let [len] = number(&mut mp)?;
        (attrs.next_hop, attrs.link_local) = next_hop(take(&mut mp, usize::from(len))?)?;
    }
    Ok(attrs)
}

pub(crate) fn put(out: &mut Vec<u8>, flags: u8, code: u8, value: &[u8]) -> Result<()> {
    if value.len() > 255 || flags & 0x10 != 0 {
        out.extend([flags | 0x10, code]);
        out.extend(u16::try_from(value.len())?.to_be_bytes());
    } else {
        out.extend([flags, code, value.len() as u8]);
    }
    out.extend_from_slice(value);
    Ok(())
}

fn write_asn(out: &mut Vec<u8>, asn: u32, wide: bool) {
    if wide {
        out.extend(asn.to_be_bytes());
    } else {
        out.extend(u16::try_from(asn).unwrap_or(23456).to_be_bytes());
    }
}
fn write_path(segments: &[AsSegment], wide: bool, as4: bool) -> Result<Vec<u8>> {
    let mut value = Vec::new();
    for segment in segments {
        ensure!(
            (1..=4).contains(&segment.kind) && !segment.asns.is_empty(),
            "invalid AS_PATH segment"
        );
        if as4 && segment.kind > 2 {
            continue;
        }
        ensure!(
            segment.kind % 2 == 0 || segment.asns.len() <= 255,
            "AS set exceeds 255 entries"
        );
        for chunk in segment.asns.chunks(255) {
            value.extend([segment.kind, chunk.len() as u8]);
            for asn in chunk {
                write_asn(&mut value, *asn, wide);
            }
        }
    }
    Ok(value)
}

pub(crate) fn encode(attrs: &Attributes, ctx: &Context, classic: bool) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    if let Some(origin) = attrs.origin {
        put(&mut out, 0x40, 1, &[origin as u8])?;
    }
    let simple;
    let segments = if attrs.segments.is_empty() && !attrs.as_path.is_empty() {
        simple = vec![AsSegment {
            kind: 2,
            asns: attrs.as_path.clone(),
        }];
        &simple
    } else {
        &attrs.segments
    };
    if attrs.origin.is_some() || !segments.is_empty() {
        put(
            &mut out,
            0x40,
            2,
            &write_path(segments, ctx.four_octet_asns, false)?,
        )?;
    }
    if classic {
        if let Some(IpAddr::V4(ip)) = attrs.next_hop {
            put(&mut out, 0x40, 3, &ip.octets())?;
        }
    }
    if let Some(med) = attrs.med {
        put(&mut out, 0x80, 4, &med.to_be_bytes())?;
    }
    if let Some(pref) = attrs.local_pref {
        put(&mut out, 0x40, 5, &pref.to_be_bytes())?;
    }
    if attrs.atomic_aggregate {
        put(&mut out, 0x40, 6, &[])?;
    }
    if let Some((asn, ip)) = attrs.aggregator {
        let mut value = vec![];
        write_asn(&mut value, asn, ctx.four_octet_asns);
        value.extend(ip.octets());
        put(&mut out, 0xc0, 7, &value)?;
    }
    if !attrs.communities.is_empty() {
        let value: Vec<_> = attrs
            .communities
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        put(&mut out, 0xc0, 8, &value)?;
    }
    if let Some(ip) = attrs.originator_id {
        put(&mut out, 0x80, 9, &ip.octets())?;
    }
    if !attrs.cluster_list.is_empty() {
        let value: Vec<_> = attrs.cluster_list.iter().flat_map(|v| v.octets()).collect();
        put(&mut out, 0x80, 10, &value)?;
    }
    if !attrs.extended_communities.is_empty() {
        put(
            &mut out,
            0xc0,
            16,
            attrs.extended_communities.as_flattened(),
        )?;
    }
    if !ctx.four_octet_asns {
        if segments
            .iter()
            .any(|s| s.kind <= 2 && s.asns.iter().any(|asn| *asn > 65535))
        {
            put(&mut out, 0xc0, 17, &write_path(segments, true, true)?)?;
        }
        if let Some((asn, ip)) = attrs.aggregator {
            if asn > 65535 {
                let mut value = asn.to_be_bytes().to_vec();
                value.extend(ip.octets());
                put(&mut out, 0xc0, 18, &value)?;
            }
        }
    }
    if !attrs.large_communities.is_empty() {
        let value: Vec<_> = attrs
            .large_communities
            .iter()
            .flatten()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        put(&mut out, 0xc0, 32, &value)?;
    }
    for attr in &attrs.unknown {
        put(&mut out, attr.flags, attr.code, &attr.value)?;
    }
    Ok(out)
}

pub fn encode_attributes(attrs: &Attributes, ctx: &Context) -> Result<Vec<u8>> {
    let mut out = encode(attrs, ctx, true)?;
    if let Some(IpAddr::V6(ip)) = attrs.next_hop {
        let mut value = vec![if attrs.link_local.is_some() { 32 } else { 16 }];
        value.extend(ip.octets());
        if let Some(link) = attrs.link_local {
            value.extend(link.octets());
        }
        put(&mut out, 0x80, 14, &value)?;
    }
    Ok(out)
}
