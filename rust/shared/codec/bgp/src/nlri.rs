use crate::{
    afi, flow_spec, mpls, safi, AddressFamily, Context, IPV4_BITS, IPV4_LEN, IPV6_BITS, IPV6_LEN,
    OCTET_BITS, RD_BITS,
};
use anyhow::{bail, ensure, Result};
use netnexus_wire::{number, take, word};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

#[derive(Debug, Clone, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Nlri {
    pub family: AddressFamily,
    pub path_id: Option<u32>,
    pub prefix: Option<(IpAddr, u8)>,
    pub labels: Vec<u32>,
    pub rd: Option<[u8; crate::RD_LEN]>,
    /// One complete opaque NLRI including length/type, without an Add-Path ID.
    pub raw: Vec<u8>,
}

/// Diagnostic for an otherwise readable labeled-unicast prefix whose entire
/// payload is shorter than one MPLS label. This never becomes a valid route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingLabel {
    pub family: AddressFamily,
    pub path_id: Option<u32>,
    pub prefix: (IpAddr, u8),
    pub raw: Vec<u8>,
}

impl fmt::Display for MissingLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Labeled Unicast NLRI has no MPLS label")
    }
}

impl std::error::Error for MissingLabel {}

fn network(addr: IpAddr, bits: u8) -> Result<IpAddr> {
    Ok(match addr {
        IpAddr::V4(ip) => {
            ensure!(bits <= IPV4_BITS, "invalid IPv4 mask");
            Ipv4Addr::from(
                u32::from(ip)
                    & u32::MAX
                        .checked_shl(u32::BITS - u32::from(bits))
                        .unwrap_or_default(),
            )
            .into()
        }
        IpAddr::V6(ip) => {
            ensure!(bits <= IPV6_BITS, "invalid IPv6 mask");
            Ipv6Addr::from(
                u128::from(ip)
                    & u128::MAX
                        .checked_shl(u128::BITS - u32::from(bits))
                        .unwrap_or_default(),
            )
            .into()
        }
    })
}

impl Nlri {
    /// Display a classic UPDATE sequence, including partial records at its
    /// boundary. Invalid masks and incomplete prefixes are never accepted by
    /// the speaker's decoder. The caller supplies the Add-Path interpretation.
    pub fn inspect_classic(
        input: &mut &[u8],
        ctx: &Context,
        errors: &mut Vec<String>,
    ) -> Option<Self> {
        let family = AddressFamily::IPV4_UNICAST;
        let mut start = *input;
        if let Ok(route) = decode_nlri(input, family, ctx) {
            return Some(route);
        }
        let path_id = if ctx.add_path.contains(&family) {
            let Ok(id) = number(&mut start) else {
                errors.push("ADD-PATH Path Identifier is truncated".into());
                *input = &[];
                return None;
            };
            Some(u32::from_be_bytes(id))
        } else {
            None
        };
        let Some((&length, body)) = start.split_first() else {
            errors.push("prefix length is missing".into());
            *input = &[];
            return None;
        };
        if length > IPV4_BITS {
            errors.push(format!(
                "prefix length {length} exceeds IPv4 maximum {IPV4_BITS}"
            ));
        }
        let len = usize::from(length).div_ceil(OCTET_BITS);
        if body.len() < len {
            errors.push("prefix is truncated".into());
        }
        let (available, rest) = body.split_at(body.len().min(len));
        *input = rest;
        let mut raw = [0; IPV4_LEN];
        let n = available.len().min(raw.len());
        raw[..n].copy_from_slice(&available[..n]);
        Some(Self {
            family,
            path_id,
            prefix: Some((Ipv4Addr::from(raw).into(), length)),
            ..Default::default()
        })
    }

    pub fn route_type(&self) -> Option<u16> {
        match (self.family.afi, self.family.safi) {
            (afi::L2VPN, safi::EVPN) | (afi::IPV4 | afi::IPV6, safi::MVPN) => {
                self.raw.first().copied().map(u16::from)
            }
            (afi::LINK_STATE, safi::LINK_STATE | safi::LINK_STATE_VPN) => {
                self.raw.first_chunk().copied().map(u16::from_be_bytes)
            }
            _ => None,
        }
    }

    pub fn ip(addr: IpAddr, bits: u8) -> Result<Self> {
        let family = if addr.is_ipv4() {
            AddressFamily::IPV4_UNICAST
        } else {
            AddressFamily::IPV6_UNICAST
        };
        Ok(Self {
            family,
            prefix: Some((network(addr, bits)?, bits)),
            ..Self::default()
        })
    }
}

impl fmt::Display for Nlri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some((ip, bits)) = self.prefix {
            write!(f, "{ip}/{bits}")
        } else {
            for byte in &self.raw {
                write!(f, "{byte:02x}")?;
            }
            Ok(())
        }
    }
}

fn ip_family(family: AddressFamily) -> bool {
    matches!(family.afi, afi::IPV4 | afi::IPV6)
        && matches!(
            family.safi,
            safi::UNICAST
                | safi::MULTICAST
                | safi::LABELED_UNICAST
                | safi::ENCAP
                | safi::VPN_UNICAST
                | safi::VPN_MULTICAST
        )
}

/// Preserve per-route boundaries even when the family-specific data is opaque.
fn opaque<'a>(input: &mut &'a [u8], family: AddressFamily) -> Result<&'a [u8]> {
    let start = *input;
    let len = match (family.afi, family.safi) {
        (afi::L2VPN, safi::EVPN) | (afi::IPV4 | afi::IPV6, safi::MVPN) => {
            let [_kind, size] = number(input)?;
            usize::from(size)
        } // EVPN, MVPN
        (afi::LINK_STATE, safi::LINK_STATE | safi::LINK_STATE_VPN) => {
            take(input, size_of::<u16>())?;
            word(input)?
        }
        (afi::L2VPN, safi::VPLS) | (afi::IPV4 | afi::IPV6, safi::UNREACHABILITY) => word(input)?,
        (afi::IPV4 | afi::IPV6, safi::FLOWSPEC | safi::VPN_FLOWSPEC) => {
            let [a] = number(input)?;
            if a >= flow_spec::EXTENDED_LENGTH {
                usize::from(u16::from_be_bytes([
                    a & !flow_spec::EXTENDED_LENGTH,
                    number::<1>(input)?[0],
                ]))
            } else {
                usize::from(a)
            }
        }
        (afi::IPV4 | afi::IPV6 | afi::OPAQUE, safi::QP) => usize::from(number::<1>(input)?[0]),
        (afi::IPV4 | afi::IPV6, safi::MDT | safi::SR_POLICY | safi::RTC) => {
            usize::from(number::<1>(input)?[0]).div_ceil(OCTET_BITS)
        }
        _ => bail!("unsupported NLRI family {}/{}", family.afi, family.safi),
    };
    take(input, len)?;
    Ok(&start[..start.len() - input.len()])
}

fn read_network(data: &[u8], afi: u16, bits: u8) -> Result<(IpAddr, u8)> {
    ensure!(
        data.len() == usize::from(bits).div_ceil(OCTET_BITS),
        "invalid network length"
    );
    let ip = if afi == afi::IPV4 {
        ensure!(bits <= IPV4_BITS, "invalid IPv4 mask");
        let mut bytes = [0; IPV4_LEN];
        bytes[..data.len()].copy_from_slice(data);
        Ipv4Addr::from(bytes).into()
    } else {
        ensure!(bits <= IPV6_BITS, "invalid IPv6 mask");
        let mut bytes = [0; IPV6_LEN];
        bytes[..data.len()].copy_from_slice(data);
        Ipv6Addr::from(bytes).into()
    };
    Ok((network(ip, bits)?, bits))
}

pub fn decode_nlri(input: &mut &[u8], family: AddressFamily, ctx: &Context) -> Result<Nlri> {
    let mut route = Nlri {
        family,
        ..Nlri::default()
    };
    if ctx.add_path.contains(&family) {
        route.path_id = Some(u32::from_be_bytes(number(input)?));
    }
    if !ip_family(family) {
        route.raw = opaque(input, family)?.to_vec();
        return Ok(route);
    }
    let [length] = number(input)?;
    let mut data = take(input, usize::from(length).div_ceil(OCTET_BITS))?;
    if family.safi == safi::LABELED_UNICAST && length < mpls::LABEL_BITS {
        return Err(MissingLabel {
            family,
            path_id: route.path_id,
            prefix: read_network(data, family.afi, length)?,
            raw: data.to_vec(),
        }
        .into());
    }
    let mut bits = length;
    if matches!(
        family.safi,
        safi::LABELED_UNICAST | safi::VPN_UNICAST | safi::VPN_MULTICAST
    ) {
        loop {
            ensure!(bits >= mpls::LABEL_BITS, "truncated MPLS label stack");
            let (label, value, _, bottom) = mpls::label_fields(number(&mut data)?);
            bits -= mpls::LABEL_BITS;
            if matches!(
                label,
                mpls::WITHDRAWAL_LABEL | mpls::LEGACY_WITHDRAWAL_LABEL
            ) {
                break;
            } // withdrawal compatibility labels
            route.labels.push(value);
            if bottom {
                break;
            }
        }
        if family.safi != safi::LABELED_UNICAST {
            ensure!(bits >= RD_BITS, "truncated VPN route distinguisher");
            route.rd = Some(number(&mut data)?);
            bits -= RD_BITS;
        }
    }
    route.prefix = Some(read_network(data, family.afi, bits)?);
    Ok(route)
}

pub fn encode_nlri(route: &Nlri, ctx: &Context) -> Result<Vec<u8>> {
    let family = route.family;
    let mut out = Vec::new();
    ensure!(
        ctx.add_path.contains(&family) == route.path_id.is_some(),
        "Add-Path ID does not match session context"
    );
    if let Some(id) = route.path_id {
        out.extend(id.to_be_bytes());
    }
    if !ip_family(family) {
        let mut raw = route.raw.as_slice();
        out.extend_from_slice(opaque(&mut raw, family)?);
        ensure!(raw.is_empty(), "trailing opaque NLRI bytes");
        return Ok(out);
    }
    let (ip, bits) = route
        .prefix
        .ok_or_else(|| anyhow::anyhow!("missing network prefix"))?;
    ensure!(
        (family.afi == afi::IPV4) == ip.is_ipv4(),
        "prefix family mismatch"
    );
    let ip = network(ip, bits)?;
    let labelled = matches!(
        family.safi,
        safi::LABELED_UNICAST | safi::VPN_UNICAST | safi::VPN_MULTICAST
    );
    ensure!(
        labelled || route.labels.is_empty(),
        "labels on unlabelled family"
    );
    ensure!(
        matches!(family.safi, safi::VPN_UNICAST | safi::VPN_MULTICAST) == route.rd.is_some(),
        "VPN route distinguisher mismatch"
    );
    let label_count = if labelled {
        route.labels.len().max(1)
    } else {
        0
    };
    out.push(u8::try_from(
        usize::from(bits)
            + label_count * usize::from(mpls::LABEL_BITS)
            + usize::from(route.rd.is_some()) * usize::from(RD_BITS),
    )?);
    if labelled && route.labels.is_empty() {
        out.extend_from_slice(&mpls::WITHDRAWAL_LABEL.to_be_bytes()[1..]);
    }
    for (i, label) in route.labels.iter().enumerate() {
        ensure!(*label <= mpls::MAX_LABEL, "invalid MPLS label");
        let entry = (label << mpls::LABEL_SHIFT) | u32::from(i + 1 == route.labels.len());
        out.extend_from_slice(&entry.to_be_bytes()[1..]);
    }
    if let Some(rd) = route.rd {
        out.extend(rd);
    }
    let size = usize::from(bits).div_ceil(OCTET_BITS);
    match ip {
        IpAddr::V4(ip) => out.extend_from_slice(&ip.octets()[..size]),
        IpAddr::V6(ip) => out.extend_from_slice(&ip.octets()[..size]),
    }
    Ok(out)
}
