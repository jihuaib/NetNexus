//! Optional attribute details. These projections never affect accepted routes.
use super::{
    as_path, attribute_name, family, link_tlv_name, list, pmsi_name, prefix_sid_name, tunnel_name,
};
use crate::{
    attr, link_tlv as ls, mpls, prefix_sid as sid, AddressFamily, AttributeRef, Attributes,
    BgpUpdate, UpdateSections,
};
use std::{fmt, net::Ipv4Addr};

/// The normalized path can hide an AS4 transition. Inspect only the borrowed
/// attribute headers and the fields that are absent from the normalized model.
pub(super) fn wire_attributes(
    f: &mut fmt::Formatter<'_>,
    update: &BgpUpdate,
    body: &[u8],
) -> fmt::Result {
    let Ok(sections) = UpdateSections::read(body) else {
        return Ok(());
    };
    let mut attrs = sections.attributes;
    while !attrs.is_empty() {
        let Ok(attr) = AttributeRef::read(&mut attrs) else {
            break;
        };
        match (attr.code, attr.value) {
            (attr::MP_UNREACH, mut value) => {
                if let Ok(af) = AddressFamily::read(&mut value) {
                    if af == AddressFamily::IPV4_UNICAST
                        && update.withdrawn.iter().all(|n| n.family == af)
                    {
                        write!(f, " MP_UNREACH_NLRI={}", family(&af))?;
                    }
                }
            }
            (attr::AS4_PATH, raw) => match crate::read_path(raw, true) {
                Ok(segments) => write!(
                    f,
                    " AS4_PATH=[{}]",
                    as_path(&Attributes {
                        segments,
                        ..Attributes::default()
                    })
                )?,
                Err(_) => f.write_str(" invalid AS4_PATH")?,
            },
            (attr::AS4_AGGREGATOR, [a, b, c, d, w, x, y, z]) => write!(
                f,
                " AS4_AGGREGATOR=AS{},{}",
                u32::from_be_bytes([*a, *b, *c, *d]),
                Ipv4Addr::new(*w, *x, *y, *z)
            )?,
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn extra_attribute(f: &mut fmt::Formatter<'_>, attr: &crate::Attribute) -> fmt::Result {
    let mut bytes = attr.value.as_slice();
    write!(
        f,
        " {}(code={},flags=0x{:02x},len={})",
        attribute_name(attr.code),
        attr.code,
        attr.flags,
        bytes.len()
    )?;
    match attr.code {
        attr::PMSI_TUNNEL => {
            if let Some([flags, kind, a, b, c]) = bytes.first_chunk() {
                let label = u32::from_be_bytes([0, *a, *b, *c]) >> mpls::LABEL_SHIFT;
                write!(
                    f,
                    " type={kind}({}) flags={flags} label={label}",
                    pmsi_name(*kind)
                )?;
            }
        }
        attr::TUNNEL_ENCAP => {
            if let Some(tunnel) = attr.tunnel_encapsulation() {
                write!(
                    f,
                    " valid={} types=[{}]",
                    tunnel.valid,
                    list(tunnel.tlvs.iter().map(|v| tunnel_name(v.kind)), ",")
                )?;
            }
        }
        attr::LINK_STATE => {
            while !bytes.is_empty() {
                let Ok((kind, value)) = crate::ls_tlv(&mut bytes) else {
                    return f.write_str(" invalid BGP-LS TLV");
                };
                write!(
                    f,
                    " {}(type={kind},len={})",
                    link_tlv_name(kind),
                    value.len()
                )?;
                match (kind, value) {
                    (ls::AUTONOMOUS_SYSTEM | ls::BGP_LS_ID | ls::MEMBER_AS, [a, b, c, d]) => {
                        write!(f, "={}", u32::from_be_bytes([*a, *b, *c, *d]))?
                    }
                    (
                        ls::IPV4_INTERFACE
                        | ls::IPV4_NEIGHBOR
                        | ls::OSPF_AREA_ID..=ls::BGP_ROUTER_ID
                        | ls::IPV4_ROUTER_ID,
                        [a, b, c, d],
                    ) => write!(f, "={}", std::net::Ipv4Addr::new(*a, *b, *c, *d))?,
                    (
                        ls::IPV6_INTERFACE
                        | ls::IPV6_NEIGHBOR
                        | ls::SRV6_SID_INFO
                        | ls::IPV6_ROUTER_ID,
                        v,
                    ) if v.len() == crate::IPV6_LEN => {
                        if let Ok(ip) = <[u8; crate::IPV6_LEN]>::try_from(v) {
                            write!(f, "={}", std::net::Ipv6Addr::from(ip))?;
                        }
                    }
                    (ls::NODE_MSD | ls::LINK_MSD, v) => {
                        for [code, depth] in v.as_chunks::<{ ls::MSD_PAIR_LEN }>().0 {
                            write!(f, " MSD{code}={depth}")?;
                        }
                    }
                    (ls::SRV6_LOCATOR, [flags, algorithm, _, _, a, b, c, d, ..]) => write!(
                        f,
                        " flags={flags} algorithm={algorithm} metric={}",
                        u32::from_be_bytes([*a, *b, *c, *d])
                    )?,
                    _ => {}
                }
            }
        }
        attr::OTC => {
            if let Ok(raw) = bytes.try_into() {
                write!(f, " AS{}", u32::from_be_bytes(raw))?;
            }
        }
        attr::PREFIX_SID => {
            while !bytes.is_empty() {
                let Ok((kind, value)) = crate::read_tlv(&mut bytes) else {
                    return f.write_str(" invalid Prefix-SID TLV");
                };
                write!(
                    f,
                    " {}(type={kind},len={})",
                    prefix_sid_name(sid::TLV_DEPTH, kind),
                    value.len()
                )?;
                match (kind, value) {
                    (sid::LABEL_INDEX, [_, _, _, a, b, c, d]) => {
                        write!(f, " label_index={}", u32::from_be_bytes([*a, *b, *c, *d]))?
                    }
                    (sid::ORIGINATOR_SRGB, [_, _, ranges @ ..]) => {
                        for &[a, b, c, d, e, g] in ranges.as_chunks::<{ sid::SRGB_RANGE_LEN }>().0 {
                            write!(
                                f,
                                " SRGB={}+{}",
                                u32::from_be_bytes([0, a, b, c]),
                                u32::from_be_bytes([0, d, e, g])
                            )?;
                        }
                    }
                    (sid::SRV6_VPN..=sid::SRV6_TRANSPORT, [_, sub @ ..]) => {
                        let mut sub = sub;
                        while !sub.is_empty() {
                            let Ok((ty, info)) = crate::read_tlv(&mut sub) else {
                                return f.write_str(" invalid SRv6 sub-TLV");
                            };
                            if let (sid::SID_INFO, [_, rest @ ..]) = (ty, info) {
                                if let Some((sid, [flags, a, b, _, ..])) =
                                    rest.split_first_chunk::<{ crate::IPV6_LEN }>()
                                {
                                    write!(
                                        f,
                                        " SID={} flags={flags} behavior={}",
                                        std::net::Ipv6Addr::from(*sid),
                                        u16::from_be_bytes([*a, *b])
                                    )?;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    Ok(())
}
