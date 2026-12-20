//! Structured, optional projections of variable-format NLRI. Keep raw bytes
//! authoritative for re-encoding, keys, and unknown extensions.
use crate::{
    afi, mvpn, qp, rd_type, safi,
    special::{hex, ip},
    unreachability as report, Nlri, SrPolicy, IPV4_BITS, IPV4_LEN, IPV6_BITS, IPV6_LEN, OCTET_BITS,
    RD_LEN,
};
use anyhow::{ensure, Context, Result};
use netnexus_wire::{number, take, word};
use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr};

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum NlriDetail {
    SrPolicy(SrPolicy),
    Mvpn(Mvpn),
    Mdt(Mdt),
    Qp(Qp),
    Unreachability(Unreachability),
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Mvpn {
    pub route_type: u8,
    pub rd: String,
    pub rd_raw: String,
    pub source_as: Option<u32>,
    pub source_ip: Option<String>,
    pub group_ip: Option<String>,
    pub originating_router_ip: Option<IpAddr>,
    pub leaf_route_key: Option<String>,
    pub leaf_route: Option<Box<Mvpn>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Mdt {
    pub rd: String,
    pub rd_raw: String,
    pub originating_router_ip: Ipv4Addr,
    pub group_ip: Ipv4Addr,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Qp {
    pub ip: IpAddr,
    pub mask: u8,
    pub dqpn: Option<u32>,
    pub dqpn_bits: Option<u8>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unreachability {
    pub ip: IpAddr,
    pub mask: u8,
    pub reporters: Vec<Reporter>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reporter {
    pub router_id: Ipv4Addr,
    pub asn: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
}

pub fn distinguisher(data: &mut &[u8]) -> Result<(String, String)> {
    let bytes = number(data)?;
    let [a, b, c, d, e, f, g, h] = bytes;
    let local = u16::from_be_bytes([g, h]);
    let raw = format!("raw:{}", hex(&bytes, ""));
    let rd = match [a, b] {
        [0, rd_type::TWO_OCTET_AS] => format!(
            "{}:{}",
            u16::from_be_bytes([c, d]),
            u32::from_be_bytes([e, f, g, h])
        ),
        [0, rd_type::IPV4] => format!("{}:{local}", Ipv4Addr::from([c, d, e, f])),
        [0, rd_type::FOUR_OCTET_AS] => format!("{}:{local}", u32::from_be_bytes([c, d, e, f])),
        _ => raw.clone(),
    };
    Ok((rd, raw))
}

fn mvpn_addr(data: &mut &[u8], v6: bool) -> Result<String> {
    let [bits] = number(data)?;
    if bits == 0 {
        return Ok("*".into());
    }
    ensure!(
        bits == if v6 { IPV6_BITS } else { IPV4_BITS },
        "invalid MVPN address length"
    );
    Ok(ip(data, v6)?.to_string())
}

impl Mvpn {
    fn decode(mut data: &[u8], v6: bool) -> Result<Self> {
        let [route_type, size] = number(&mut data)?;
        ensure!(
            data.len() == usize::from(size)
                && (mvpn::INTRA_AS_I_PMSI_AD..=mvpn::SOURCE_TREE_JOIN).contains(&route_type),
            "invalid MVPN route"
        );
        let mut leaf_route = None;
        let mut leaf_route_key = None;
        let (rd, rd_raw) = if route_type == mvpn::LEAF_AD {
            let [kind, len] = *data
                .first_chunk::<{ mvpn::HEADER_LEN }>()
                .context("missing MVPN Leaf A-D key")?;
            ensure!(kind != mvpn::LEAF_AD, "nested MVPN Leaf A-D keys");
            let key = take(&mut data, mvpn::HEADER_LEN + usize::from(len))?;
            let inner = Self::decode(key, v6)?;
            let rd = (inner.rd.clone(), inner.rd_raw.clone());
            leaf_route_key = Some(hex(key, ""));
            leaf_route = Some(Box::new(inner));
            rd
        } else {
            distinguisher(&mut data)?
        };
        let source_as = if matches!(
            route_type,
            mvpn::INTER_AS_I_PMSI_AD | mvpn::SHARED_TREE_JOIN | mvpn::SOURCE_TREE_JOIN
        ) {
            Some(u32::from_be_bytes(number(&mut data)?))
        } else {
            None
        };
        let (source_ip, group_ip) = if matches!(
            route_type,
            mvpn::S_PMSI_AD | mvpn::SOURCE_ACTIVE_AD..=mvpn::SOURCE_TREE_JOIN
        ) {
            (
                Some(mvpn_addr(&mut data, v6)?),
                Some(mvpn_addr(&mut data, v6)?),
            )
        } else {
            (None, None)
        };
        let originating_router_ip = if matches!(
            route_type,
            mvpn::INTRA_AS_I_PMSI_AD | mvpn::S_PMSI_AD | mvpn::LEAF_AD
        ) {
            let ipv6 = data.len() == IPV6_LEN;
            Some(ip(&mut data, ipv6)?)
        } else {
            None
        };
        ensure!(data.is_empty(), "unexpected MVPN route bytes");
        Ok(Self {
            route_type,
            rd,
            rd_raw,
            source_as,
            source_ip,
            group_ip,
            originating_router_ip,
            leaf_route_key,
            leaf_route,
        })
    }

    fn text(&self) -> String {
        let name = match self.route_type {
            mvpn::INTRA_AS_I_PMSI_AD => "INTRA_AS_I_PMSI_AD",
            mvpn::INTER_AS_I_PMSI_AD => "INTER_AS_I_PMSI_AD",
            mvpn::S_PMSI_AD => "S_PMSI_AD",
            mvpn::LEAF_AD => "LEAF_AD",
            mvpn::SOURCE_ACTIVE_AD => "SOURCE_ACTIVE_AD",
            mvpn::SHARED_TREE_JOIN => "SHARED_TREE_JOIN",
            _ => "SOURCE_TREE_JOIN",
        };
        let mut fields = vec![format!("MVPN {name}")];
        if let Some(leaf) = &self.leaf_route {
            fields.push(format!("Key [{}]", leaf.text()));
        }
        if let Some(asn) = self.source_as {
            fields.push(format!("AS {asn}"));
        }
        if let Some(source) = &self.source_ip {
            fields.push(format!("Source {source}"));
        }
        if let Some(group) = &self.group_ip {
            fields.push(format!("Group {group}"));
        }
        if let Some(origin) = self.originating_router_ip {
            fields.push(format!("Origin {origin}"));
        }
        fields.join(" · ")
    }
}

const MDT_LEN: usize = RD_LEN + 2 * IPV4_LEN;
const MDT_BITS: u8 = (MDT_LEN as u8) * u8::BITS as u8;
impl Mdt {
    fn decode(mut data: &[u8]) -> Result<Self> {
        ensure!(
            number::<1>(&mut data)? == [MDT_BITS] && data.len() == MDT_LEN,
            "invalid MDT length"
        );
        let (rd, rd_raw) = distinguisher(&mut data)?;
        let originating_router_ip = Ipv4Addr::from(number::<IPV4_LEN>(&mut data)?);
        let group_ip = Ipv4Addr::from(number::<IPV4_LEN>(&mut data)?);
        Ok(Self {
            rd,
            rd_raw,
            originating_router_ip,
            group_ip,
        })
    }
}

fn prefix(data: &mut &[u8], v6: bool) -> Result<(IpAddr, u8)> {
    let [bits] = number(data)?;
    ensure!(
        bits <= if v6 { IPV6_BITS } else { IPV4_BITS },
        "prefix exceeds address width"
    );
    let size = usize::from(bits).div_ceil(OCTET_BITS);
    let mut bytes = [0; IPV6_LEN];
    bytes[..size].copy_from_slice(take(data, size)?);
    Nlri::ip(ip(&mut bytes.as_slice(), v6)?, bits)?
        .prefix
        .context("invalid prefix")
}

impl Qp {
    fn decode(mut data: &[u8], v6: bool) -> Result<Self> {
        let [size] = number(&mut data)?;
        ensure!(data.len() == usize::from(size), "invalid QP length");
        let (mut dqpn, mut dqpn_bits, mut network) = (None, None, None);
        while !data.is_empty() {
            let [kind] = number(&mut data)?;
            if kind == qp::PREFIX {
                network = Some(prefix(&mut data, v6)?);
            } else {
                let [bits] = number(&mut data)?;
                let value = take(&mut data, usize::from(bits).div_ceil(OCTET_BITS))?;
                if kind == qp::DQPN {
                    ensure!(bits <= qp::MAX_DQPN_BITS, "DQPN exceeds 24 bits");
                    let n = value
                        .iter()
                        .fold(0u32, |n, &b| (n << u8::BITS) | u32::from(b));
                    dqpn = Some(n & ((1 << bits) - 1));
                    dqpn_bits = Some(bits);
                }
            }
        }
        let (ip, mask) = network.context("missing QP prefix")?;
        Ok(Self {
            ip,
            mask,
            dqpn,
            dqpn_bits,
        })
    }
}

pub fn tlv<'a>(data: &mut &'a [u8]) -> Result<(u8, &'a [u8])> {
    let [kind] = number(data)?;
    let len = word(data)?;
    Ok((kind, take(data, len)?))
}

impl Unreachability {
    fn decode(mut data: &[u8], v6: bool) -> Result<Self> {
        ensure!(
            word(&mut data)? == data.len(),
            "invalid Unreachability length"
        );
        let (ip, mask) = prefix(&mut data, v6)?;
        let mut reporters = vec![];
        while !data.is_empty() {
            let (kind, mut value) = tlv(&mut data)?;
            if kind != report::REPORTER || value.len() < report::REPORTER_LEN {
                continue;
            }
            let router_id = Ipv4Addr::from(number::<IPV4_LEN>(&mut value)?);
            let asn = u32::from_be_bytes(number(&mut value)?);
            let mut reason = None;
            let mut timestamp = None;
            while !value.is_empty() {
                let (kind, mut sub) = tlv(&mut value)?;
                match (kind, sub.len()) {
                    (report::REASON, report::REASON_LEN) if reason.is_none() => {
                        reason = Some(u16::from_be_bytes(number(&mut sub)?))
                    }
                    (report::TIMESTAMP, report::TIMESTAMP_LEN) if timestamp.is_none() => {
                        timestamp = Some(u64::from_be_bytes(number(&mut sub)?).to_string())
                    }
                    _ => {}
                }
            }
            reporters.push(Reporter {
                router_id,
                asn,
                reason,
                timestamp,
            });
        }
        Ok(Self {
            ip,
            mask,
            reporters,
        })
    }
}

impl Nlri {
    pub fn detail(&self) -> Option<NlriDetail> {
        let v6 = self.family.afi == afi::IPV6;
        Some(match (self.family.afi, self.family.safi) {
            (afi::IPV4 | afi::IPV6, safi::MVPN) => {
                NlriDetail::Mvpn(Mvpn::decode(&self.raw, v6).ok()?)
            }
            (afi::IPV4, safi::MDT) => NlriDetail::Mdt(Mdt::decode(&self.raw).ok()?),
            (afi::IPV4 | afi::IPV6, safi::SR_POLICY) => NlriDetail::SrPolicy(self.sr_policy()?),
            (afi::IPV4 | afi::IPV6, safi::UNREACHABILITY) => {
                NlriDetail::Unreachability(Unreachability::decode(&self.raw, v6).ok()?)
            }
            (afi::IPV4 | afi::IPV6, safi::QP) => NlriDetail::Qp(Qp::decode(&self.raw, v6).ok()?),
            _ => return None,
        })
    }
}
impl NlriDetail {
    pub(super) fn text(&self) -> String {
        match self {
            Self::SrPolicy(sr) => format!(
                "sr-policy:{}:{}:{}",
                sr.distinguisher, sr.color, sr.endpoint
            ),
            Self::Mvpn(m) => m.text(),
            Self::Mdt(m) => format!("{} · {} · {}", m.rd, m.originating_router_ip, m.group_ip),
            Self::Qp(q) => match (q.dqpn, q.dqpn_bits) {
                (Some(n), Some(bits)) => format!("{}/{} · DQPN {n}/{bits}", q.ip, q.mask),
                _ => format!("{}/{}", q.ip, q.mask),
            },
            Self::Unreachability(u) => format!("{}/{}", u.ip, u.mask),
        }
    }
}
