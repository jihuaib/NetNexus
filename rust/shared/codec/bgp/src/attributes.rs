use crate::{
    attr, attr_flags, origin, segment, Context, AFI_SAFI_LEN, AS_TRANS, IPV4_LEN, IPV6_LEN,
    IPV6_PAIR_LEN, RD_LEN,
};
use anyhow::{bail, ensure, Result};
use netnexus_wire::{number, take, word};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub enum Origin {
    Igp = 0,
    Egp = 1,
    Incomplete = 2,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct AsSegment {
    /// AS_SET, AS_SEQUENCE, AS_CONFED_SEQUENCE or AS_CONFED_SET.
    pub kind: u8,
    pub asns: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct Attribute {
    pub flags: u8,
    pub code: u8,
    pub value: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Hash)]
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
    pub extended_communities: Vec<[u8; crate::extended_community::LEN]>,
    pub large_communities: Vec<[u32; crate::LARGE_COMMUNITY_COMPONENTS]>,
    pub unknown: Vec<Attribute>,
}

fn read_asn(input: &mut &[u8], wide: bool) -> Result<u32> {
    Ok(if wide {
        u32::from_be_bytes(number(input)?)
    } else {
        u32::from(u16::from_be_bytes(number(input)?))
    })
}

pub fn read_path(input: &[u8], wide: bool) -> Result<Vec<AsSegment>> {
    let mut segments = Vec::new();
    read_segments(input, wide, &mut segments).map_err(|(err, _)| err)?;
    Ok(segments)
}

fn read_segments(
    mut input: &[u8],
    wide: bool,
    segments: &mut Vec<AsSegment>,
) -> Result<(), (anyhow::Error, &'static str)> {
    while !input.is_empty() {
        let [kind, count] = number(&mut input)
            .map_err(|err| (err.into(), "AS_PATH segment header is truncated"))?;
        if !(segment::SET..=segment::CONFED_SET).contains(&kind) || count == 0 {
            return Err((
                anyhow::anyhow!("invalid AS_PATH segment"),
                "AS_PATH segment type or count is invalid",
            ));
        }
        let mut asns = Vec::with_capacity(usize::from(count));
        for _ in 0..count {
            asns.push(
                read_asn(&mut input, wide)
                    .map_err(|err| (err, "AS_PATH segment value is truncated"))?,
            );
        }
        segments.push(AsSegment { kind, asns });
    }
    Ok(())
}

impl AsSegment {
    /// Retain complete segments on a partial capture. Only switch ASN width
    /// when the entire legacy path can be decoded.
    pub fn inspect_path(input: &[u8], allow_legacy: bool) -> (Vec<Self>, Option<&'static str>) {
        let mut segments = Vec::new();
        match read_segments(input, true, &mut segments) {
            Ok(()) => (segments, None),
            Err((_, problem)) => {
                if allow_legacy {
                    if let Ok(legacy) = read_path(input, false) {
                        return (legacy, None);
                    }
                }
                (segments, Some(problem))
            }
        }
    }
}

fn path_len(path: &[AsSegment]) -> usize {
    path.iter()
        .map(|s| match s.kind {
            segment::SET => 1,
            segment::SEQUENCE => s.asns.len(),
            _ => 0,
        })
        .sum()
}

// RFC 6793: retain the leading non-AS4 hops added by old speakers, counting
// a set as one hop and preserving adjacent confederation segments.
fn restore_path(path: &mut Vec<AsSegment>, suffix: Vec<AsSegment>) {
    if suffix.is_empty() || suffix.iter().any(|s| s.kind > segment::SEQUENCE) {
        return;
    }
    let Some(mut leading) = path_len(path).checked_sub(path_len(&suffix)) else {
        return;
    };
    let mut keep = 0;
    for seg in path.iter_mut() {
        if seg.kind <= segment::SEQUENCE {
            if leading == 0 {
                break;
            }
            if seg.kind == segment::SET {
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
    // For a VPN next hop, one RD may precede the pair or each IPv6 address.
    const VPN_V4: usize = RD_LEN + IPV4_LEN;
    const VPN_V6: usize = RD_LEN + IPV6_LEN;
    const VPN_V6_PAIR: usize = RD_LEN + IPV6_PAIR_LEN;
    const VPN_V6_PAIR_WITH_TWO_RDS: usize = 2 * VPN_V6;
    if matches!(
        input.len(),
        VPN_V4 | VPN_V6 | VPN_V6_PAIR | VPN_V6_PAIR_WITH_TWO_RDS
    ) {
        take(&mut input, RD_LEN)?;
    }
    let hop = match input.len() {
        0 => return Ok((None, None)),
        IPV4_LEN => Ipv4Addr::from(number::<IPV4_LEN>(&mut input)?).into(),
        IPV6_LEN | IPV6_PAIR_LEN | VPN_V6_PAIR => {
            Ipv6Addr::from(number::<IPV6_LEN>(&mut input)?).into()
        }
        _ => bail!("invalid MP_REACH next hop length"),
    };
    if input.len() == VPN_V6 {
        take(&mut input, RD_LEN)?;
    }
    let local = if input.is_empty() {
        None
    } else {
        Some(Ipv6Addr::from(number::<IPV6_LEN>(&mut input)?))
    };
    Ok((Some(hop), local))
}

const ATTRIBUTES_PER_WORD: u8 = u64::BITS as u8;
const SEEN_WORDS: usize = (u8::MAX as usize + 1) / ATTRIBUTES_PER_WORD as usize;

#[derive(Default)]
pub(crate) struct Decoded<'a> {
    pub attrs: Attributes,
    pub reach: Option<&'a [u8]>,
    pub unreach: Option<&'a [u8]>,
    pub seen: [u64; SEEN_WORDS],
}
impl Decoded<'_> {
    pub fn has(&self, code: u8) -> bool {
        self.seen[usize::from(code / ATTRIBUTES_PER_WORD)] & (1 << (code % ATTRIBUTES_PER_WORD))
            != 0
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
    /// Read the aggregator as it appeared on the wire, before AS4
    /// reconstruction has a chance to replace or discard it.
    pub fn aggregator(&self) -> Result<(u32, Ipv4Addr)> {
        ensure!(
            matches!(self.code, attr::AGGREGATOR | attr::AS4_AGGREGATOR)
                && self.inspection_error().is_none(),
            "invalid aggregator"
        );
        let mut value = self.value;
        let asn = read_asn(&mut value, self.value.len() == crate::AS4_AGGREGATOR_LEN)?;
        Ok((asn, Ipv4Addr::from(number::<IPV4_LEN>(&mut value)?)))
    }

    /// As for read(), with a diagnostic for the first incomplete field.
    pub fn inspect(input: &mut &'a [u8]) -> Result<Self, &'static str> {
        let before = *input;
        Self::read(input).map_err(|_| match before.len() - input.len() {
            0 => "Path attribute header is truncated",
            crate::ATTR_LENGTH_OFFSET if before[0] & attr_flags::EXTENDED_LENGTH != 0 => {
                "Path attribute extended length is truncated"
            }
            crate::ATTR_LENGTH_OFFSET => "Path attribute length is truncated",
            _ => "Path attribute value exceeds its section",
        })
    }

    /// Validate a bounded record in isolation, even before the peer ASN width
    /// is known. Full session decoding additionally enforces negotiated context.
    pub fn inspection_error(&self) -> Option<String> {
        let size = self.value.len();
        let valid = match self.code {
            attr::ORIGIN => size == 1,
            attr::NEXT_HOP | attr::ORIGINATOR_ID => size == IPV4_LEN,
            attr::MED | attr::LOCAL_PREF | attr::OTC => size == size_of::<u32>(),
            attr::ATOMIC_AGGREGATE => size == 0,
            attr::AGGREGATOR => {
                size == IPV4_LEN + size_of::<u16>() || size == crate::AS4_AGGREGATOR_LEN
            }
            attr::AS4_AGGREGATOR => size == crate::AS4_AGGREGATOR_LEN,
            attr::CLUSTER_LIST => size > 0 && size.is_multiple_of(IPV4_LEN),
            _ => true,
        };
        if !valid {
            return Some(format!("Invalid attribute length {size}"));
        }
        if self.code == attr::ORIGIN && self.value[0] > origin::INCOMPLETE {
            return Some("ORIGIN value is invalid".into());
        }
        if (self.code == attr::COMMUNITIES && !size.is_multiple_of(size_of::<u32>()))
            || (self.code == attr::EXTENDED_COMMUNITIES
                && !size.is_multiple_of(crate::extended_community::LEN))
        {
            return Some("Community attribute value is truncated".into());
        }
        None
    }

    pub fn read(input: &mut &'a [u8]) -> Result<Self> {
        let [flags, code] = number(input)?;
        let size = if flags & attr_flags::EXTENDED_LENGTH != 0 {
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
        result.seen[usize::from(code / ATTRIBUTES_PER_WORD)] |= 1 << (code % ATTRIBUTES_PER_WORD);
        let attrs = &mut result.attrs;
        match code {
            attr::ORIGIN => {
                attrs.origin = Some(match number(&mut value)? {
                    [origin::IGP] => Origin::Igp,
                    [origin::EGP] => Origin::Egp,
                    [origin::INCOMPLETE] => Origin::Incomplete,
                    _ => bail!("invalid origin"),
                })
            }
            attr::AS_PATH => {
                attrs.segments = read_path(value, ctx.four_octet_asns)?;
                continue;
            }
            attr::NEXT_HOP => {
                attrs.next_hop = Some(Ipv4Addr::from(number::<IPV4_LEN>(&mut value)?).into())
            }
            attr::MED => attrs.med = Some(u32::from_be_bytes(number(&mut value)?)),
            attr::LOCAL_PREF => attrs.local_pref = Some(u32::from_be_bytes(number(&mut value)?)),
            attr::ATOMIC_AGGREGATE => attrs.atomic_aggregate = true,
            attr::AGGREGATOR => {
                attrs.aggregator = Some((
                    read_asn(&mut value, ctx.four_octet_asns)?,
                    Ipv4Addr::from(number::<IPV4_LEN>(&mut value)?),
                ))
            }
            attr::COMMUNITIES => {
                while !value.is_empty() {
                    attrs
                        .communities
                        .push(u32::from_be_bytes(number(&mut value)?));
                }
            }
            attr::ORIGINATOR_ID => {
                attrs.originator_id = Some(Ipv4Addr::from(number::<IPV4_LEN>(&mut value)?))
            }
            attr::CLUSTER_LIST => {
                while !value.is_empty() {
                    attrs
                        .cluster_list
                        .push(Ipv4Addr::from(number::<IPV4_LEN>(&mut value)?));
                }
            }
            attr::MP_REACH => {
                result.reach = Some(value);
                continue;
            }
            attr::MP_UNREACH => {
                result.unreach = Some(value);
                continue;
            }
            attr::EXTENDED_COMMUNITIES => {
                while !value.is_empty() {
                    attrs.extended_communities.push(number(&mut value)?);
                }
            }
            attr::AS4_PATH => {
                if !ctx.four_octet_asns {
                    as4 = read_path(value, true)?;
                }
                continue;
            }
            attr::AS4_AGGREGATOR => {
                agg4 = Some((
                    read_asn(&mut value, true)?,
                    Ipv4Addr::from(number::<IPV4_LEN>(&mut value)?),
                ))
            }
            attr::LARGE_COMMUNITIES => {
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
            (Some((asn, _)), Some(agg)) if asn == u32::from(AS_TRANS) => {
                attrs.aggregator = Some(agg)
            }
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
            take(&mut mp, AFI_SAFI_LEN)?;
        }
        let [len] = number(&mut mp)?;
        (attrs.next_hop, attrs.link_local) = next_hop(take(&mut mp, usize::from(len))?)?;
    }
    Ok(attrs)
}

pub(crate) fn put(out: &mut Vec<u8>, flags: u8, code: u8, value: &[u8]) -> Result<()> {
    if value.len() > usize::from(u8::MAX) || flags & attr_flags::EXTENDED_LENGTH != 0 {
        out.extend([flags | attr_flags::EXTENDED_LENGTH, code]);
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
        out.extend(u16::try_from(asn).unwrap_or(AS_TRANS).to_be_bytes());
    }
}
fn write_path(segments: &[AsSegment], wide: bool, as4: bool) -> Result<Vec<u8>> {
    let mut value = Vec::new();
    for segment in segments {
        ensure!(
            (segment::SET..=segment::CONFED_SET).contains(&segment.kind)
                && !segment.asns.is_empty(),
            "invalid AS_PATH segment"
        );
        if as4 && segment.kind > segment::SEQUENCE {
            continue;
        }
        ensure!(
            matches!(segment.kind, segment::SEQUENCE | segment::CONFED_SET)
                || segment.asns.len() <= segment::MAX_ASNS,
            "AS set exceeds 255 entries"
        );
        for chunk in segment.asns.chunks(segment::MAX_ASNS) {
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
        put(
            &mut out,
            attr_flags::TRANSITIVE,
            attr::ORIGIN,
            &[origin as u8],
        )?;
    }
    let simple;
    let segments = if attrs.segments.is_empty() && !attrs.as_path.is_empty() {
        simple = vec![AsSegment {
            kind: segment::SEQUENCE,
            asns: attrs.as_path.clone(),
        }];
        &simple
    } else {
        &attrs.segments
    };
    if attrs.origin.is_some() || !segments.is_empty() {
        put(
            &mut out,
            attr_flags::TRANSITIVE,
            attr::AS_PATH,
            &write_path(segments, ctx.four_octet_asns, false)?,
        )?;
    }
    if classic {
        if let Some(IpAddr::V4(ip)) = attrs.next_hop {
            put(
                &mut out,
                attr_flags::TRANSITIVE,
                attr::NEXT_HOP,
                &ip.octets(),
            )?;
        }
    }
    if let Some(med) = attrs.med {
        put(
            &mut out,
            attr_flags::OPTIONAL,
            attr::MED,
            &med.to_be_bytes(),
        )?;
    }
    if let Some(pref) = attrs.local_pref {
        put(
            &mut out,
            attr_flags::TRANSITIVE,
            attr::LOCAL_PREF,
            &pref.to_be_bytes(),
        )?;
    }
    if attrs.atomic_aggregate {
        put(
            &mut out,
            attr_flags::TRANSITIVE,
            attr::ATOMIC_AGGREGATE,
            &[],
        )?;
    }
    if let Some((asn, ip)) = attrs.aggregator {
        let mut value = vec![];
        write_asn(&mut value, asn, ctx.four_octet_asns);
        value.extend(ip.octets());
        put(
            &mut out,
            attr_flags::OPTIONAL_TRANSITIVE,
            attr::AGGREGATOR,
            &value,
        )?;
    }
    if !attrs.communities.is_empty() {
        let value: Vec<_> = attrs
            .communities
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        put(
            &mut out,
            attr_flags::OPTIONAL_TRANSITIVE,
            attr::COMMUNITIES,
            &value,
        )?;
    }
    if let Some(ip) = attrs.originator_id {
        put(
            &mut out,
            attr_flags::OPTIONAL,
            attr::ORIGINATOR_ID,
            &ip.octets(),
        )?;
    }
    if !attrs.cluster_list.is_empty() {
        let value: Vec<_> = attrs.cluster_list.iter().flat_map(|v| v.octets()).collect();
        put(&mut out, attr_flags::OPTIONAL, attr::CLUSTER_LIST, &value)?;
    }
    if !attrs.extended_communities.is_empty() {
        put(
            &mut out,
            attr_flags::OPTIONAL_TRANSITIVE,
            attr::EXTENDED_COMMUNITIES,
            attrs.extended_communities.as_flattened(),
        )?;
    }
    if !ctx.four_octet_asns {
        if segments.iter().any(|s| {
            s.kind <= segment::SEQUENCE && s.asns.iter().any(|asn| *asn > u32::from(u16::MAX))
        }) {
            put(
                &mut out,
                attr_flags::OPTIONAL_TRANSITIVE,
                attr::AS4_PATH,
                &write_path(segments, true, true)?,
            )?;
        }
        if let Some((asn, ip)) = attrs.aggregator {
            if asn > u32::from(u16::MAX) {
                let mut value = asn.to_be_bytes().to_vec();
                value.extend(ip.octets());
                put(
                    &mut out,
                    attr_flags::OPTIONAL_TRANSITIVE,
                    attr::AS4_AGGREGATOR,
                    &value,
                )?;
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
        put(
            &mut out,
            attr_flags::OPTIONAL_TRANSITIVE,
            attr::LARGE_COMMUNITIES,
            &value,
        )?;
    }
    for attr in &attrs.unknown {
        put(&mut out, attr.flags, attr.code, &attr.value)?;
    }
    Ok(out)
}

pub fn encode_attributes(attrs: &Attributes, ctx: &Context) -> Result<Vec<u8>> {
    let mut out = encode(attrs, ctx, true)?;
    if let Some(IpAddr::V6(ip)) = attrs.next_hop {
        let mut value = vec![if attrs.link_local.is_some() {
            IPV6_PAIR_LEN as u8
        } else {
            IPV6_LEN as u8
        }];
        value.extend(ip.octets());
        if let Some(link) = attrs.link_local {
            value.extend(link.octets());
        }
        put(&mut out, attr_flags::OPTIONAL, attr::MP_REACH, &value)?;
    }
    Ok(out)
}
