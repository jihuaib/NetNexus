use crate::{AddressFamily, Context};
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
    pub rd: Option<[u8; 8]>,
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
            ensure!(bits <= 32, "invalid IPv4 mask");
            Ipv4Addr::from(
                u32::from(ip)
                    & u32::MAX
                        .checked_shl(32 - u32::from(bits))
                        .unwrap_or_default(),
            )
            .into()
        }
        IpAddr::V6(ip) => {
            ensure!(bits <= 128, "invalid IPv6 mask");
            Ipv6Addr::from(
                u128::from(ip)
                    & u128::MAX
                        .checked_shl(128 - u32::from(bits))
                        .unwrap_or_default(),
            )
            .into()
        }
    })
}

impl Nlri {
    pub fn route_type(&self) -> Option<u16> {
        match (self.family.afi, self.family.safi) {
            (25, 70) | (1 | 2, 5) => self.raw.first().copied().map(u16::from),
            (16388, 71 | 72) => self.raw.first_chunk().copied().map(u16::from_be_bytes),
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
    matches!(family.afi, 1 | 2) && matches!(family.safi, 1 | 2 | 4 | 7 | 128 | 129)
}

/// Preserve per-route boundaries even when the family-specific data is opaque.
fn opaque<'a>(input: &mut &'a [u8], family: AddressFamily) -> Result<&'a [u8]> {
    let start = *input;
    let len = match (family.afi, family.safi) {
        (25, 70) | (1 | 2, 5) => usize::from(number::<2>(input)?[1]), // EVPN, MVPN
        (16388, 71 | 72) => {
            take(input, 2)?;
            word(input)?
        }
        (25, 65) | (1 | 2, 81) => word(input)?,
        (1 | 2, 133 | 134) => {
            let [a] = number(input)?;
            if a >= 240 {
                usize::from(u16::from_be_bytes([a & 15, number::<1>(input)?[0]]))
            } else {
                usize::from(a)
            }
        }
        (1 | 2 | 16397, 241) => usize::from(number::<1>(input)?[0]),
        (1 | 2, 66 | 73 | 132) => usize::from(number::<1>(input)?[0]).div_ceil(8),
        _ => bail!("unsupported NLRI family {}/{}", family.afi, family.safi),
    };
    take(input, len)?;
    Ok(&start[..start.len() - input.len()])
}

fn read_network(data: &[u8], afi: u16, bits: u8) -> Result<(IpAddr, u8)> {
    ensure!(
        data.len() == usize::from(bits).div_ceil(8),
        "invalid network length"
    );
    let ip = if afi == 1 {
        ensure!(bits <= 32, "invalid IPv4 mask");
        let mut bytes = [0; 4];
        bytes[..data.len()].copy_from_slice(data);
        Ipv4Addr::from(bytes).into()
    } else {
        ensure!(bits <= 128, "invalid IPv6 mask");
        let mut bytes = [0; 16];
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
    let mut data = take(input, usize::from(length).div_ceil(8))?;
    if family.safi == 4 && length < 24 {
        return Err(MissingLabel {
            family,
            path_id: route.path_id,
            prefix: read_network(data, family.afi, length)?,
            raw: data.to_vec(),
        }
        .into());
    }
    let mut bits = length;
    if matches!(family.safi, 4 | 128 | 129) {
        loop {
            ensure!(bits >= 24, "truncated MPLS label stack");
            let [a, b, c] = number(&mut data)?;
            let label = u32::from_be_bytes([0, a, b, c]);
            bits -= 24;
            if matches!(label, 0x800000 | 0) {
                break;
            } // withdrawal compatibility labels
            route.labels.push(label >> 4);
            if c & 1 != 0 {
                break;
            }
        }
        if family.safi != 4 {
            ensure!(bits >= 64, "truncated VPN route distinguisher");
            route.rd = Some(number(&mut data)?);
            bits -= 64;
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
    ensure!((family.afi == 1) == ip.is_ipv4(), "prefix family mismatch");
    let ip = network(ip, bits)?;
    let labelled = matches!(family.safi, 4 | 128 | 129);
    ensure!(
        labelled || route.labels.is_empty(),
        "labels on unlabelled family"
    );
    ensure!(
        matches!(family.safi, 128 | 129) == route.rd.is_some(),
        "VPN route distinguisher mismatch"
    );
    let label_count = if labelled {
        route.labels.len().max(1)
    } else {
        0
    };
    out.push(u8::try_from(
        usize::from(bits) + label_count * 24 + usize::from(route.rd.is_some()) * 64,
    )?);
    if labelled && route.labels.is_empty() {
        out.extend([0x80, 0, 0]);
    }
    for (i, label) in route.labels.iter().enumerate() {
        ensure!(*label <= 0xfffff, "invalid MPLS label");
        let entry = (label << 4) | u32::from(i + 1 == route.labels.len());
        out.extend_from_slice(&entry.to_be_bytes()[1..]);
    }
    if let Some(rd) = route.rd {
        out.extend(rd);
    }
    let size = usize::from(bits).div_ceil(8);
    match ip {
        IpAddr::V4(ip) => out.extend_from_slice(&ip.octets()[..size]),
        IpAddr::V6(ip) => out.extend_from_slice(&ip.octets()[..size]),
    }
    Ok(out)
}
