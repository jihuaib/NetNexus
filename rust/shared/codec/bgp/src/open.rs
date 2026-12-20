use crate::{
    add_path, capability, role, AddressFamily, AS_TRANS, CAPABILITIES_PARAMETER,
    CAPABILITY_HEADER_LEN, EXTENDED_PARAMETERS, HOLD_TIME_DISABLED, PARAMETER_HEADER_LEN, VERSION,
};
use anyhow::{bail, ensure, Result};
use netnexus_wire::{number, take, word};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

/// Wire context for exactly one direction. The opposite direction can have
/// a different set of negotiated Add-Path families.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    pub four_octet_asns: bool,
    pub add_path: Vec<AddressFamily>,
}
impl Default for Context {
    fn default() -> Self {
        Self {
            four_octet_asns: true,
            add_path: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Negotiated {
    pub hold_time: u16,
    pub families: Vec<AddressFamily>,
    pub send: Context,
    pub receive: Context,
    pub route_refresh: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capability {
    pub code: u8,
    pub value: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Open {
    pub asn: u32,
    pub hold_time: u16,
    pub router_id: Ipv4Addr,
    pub families: Vec<AddressFamily>,
    pub four_octet_asns: bool,
    pub add_path: Vec<(AddressFamily, u8)>,
    pub route_refresh: bool,
    pub role: Option<u8>,
    pub extended_next_hop: Vec<(AddressFamily, u16)>,
    pub unknown: Vec<Capability>,
}

impl Default for Open {
    fn default() -> Self {
        Self {
            asn: 0,
            hold_time: HOLD_TIME_DISABLED,
            router_id: Ipv4Addr::UNSPECIFIED,
            families: Vec::new(),
            four_octet_asns: false,
            add_path: Vec::new(),
            route_refresh: false,
            role: None,
            extended_next_hop: Vec::new(),
            unknown: Vec::new(),
        }
    }
}

/// OPEN optional parameters and capability TLVs use the same type/length
/// envelope. Only the outer parameter length is extended by RFC 9072.
pub fn read_parameter<'a>(input: &mut &'a [u8], extended: bool) -> Result<(u8, &'a [u8])> {
    let [kind] = number(input)?;
    let size = if extended {
        word(input)?
    } else {
        usize::from(number::<1>(input)?[0])
    };
    Ok((kind, take(input, size)?))
}

impl Open {
    pub fn negotiate(&self, remote: &Self) -> Negotiated {
        let families = if self.families.is_empty() || remote.families.is_empty() {
            vec![AddressFamily::IPV4_UNICAST]
        } else {
            self.families
                .iter()
                .copied()
                .filter(|f| remote.families.contains(f))
                .collect()
        };
        let direction = |sender: &Open, receiver: &Open| Context {
            four_octet_asns: sender.four_octet_asns && receiver.four_octet_asns,
            add_path: families
                .iter()
                .copied()
                .filter(|family| {
                    sender
                        .add_path
                        .iter()
                        .any(|(f, d)| f == family && d & add_path::SEND != 0)
                        && receiver
                            .add_path
                            .iter()
                            .any(|(f, d)| f == family && d & add_path::RECEIVE != 0)
                })
                .collect(),
        };
        Negotiated {
            hold_time: self.hold_time.min(remote.hold_time),
            send: direction(self, remote),
            receive: direction(remote, self),
            route_refresh: self.route_refresh && remote.route_refresh,
            families,
        }
    }

    pub(crate) fn decode(input: &[u8]) -> Result<Self> {
        Self::inspect(input, |_, _| {})
    }

    /// Inspect an OPEN body in transmission order, before normalizing repeated
    /// capabilities and replacing the two-octet AS field with a four-octet ASN.
    pub fn inspect(mut input: &[u8], mut visit: impl FnMut(u8, &[u8])) -> Result<Self> {
        ensure!(
            number::<1>(&mut input)? == [VERSION],
            "unsupported BGP version"
        );
        let asn = u32::from(u16::from_be_bytes(number(&mut input)?));
        let hold_time = u16::from_be_bytes(number(&mut input)?);
        let router_id = Ipv4Addr::from(number::<{ crate::IPV4_LEN }>(&mut input)?);
        let [size] = number(&mut input)?;
        // RFC 9072 uses a non-zero old length and type 255 as a sentinel.
        let extended = size != 0 && input.first() == Some(&EXTENDED_PARAMETERS);
        let size = if extended {
            take(&mut input, 1)?;
            word(&mut input)?
        } else {
            usize::from(size)
        };
        ensure!(
            input.len() == size,
            "invalid OPEN optional parameter length"
        );
        let mut open = Self {
            asn,
            hold_time,
            router_id,
            ..Self::default()
        };
        while !input.is_empty() {
            let (kind, mut parameter) = read_parameter(&mut input, extended)?;
            ensure!(
                kind == CAPABILITIES_PARAMETER,
                "unsupported OPEN optional parameter {kind}"
            );
            while !parameter.is_empty() {
                let (code, value) = read_parameter(&mut parameter, false)?;
                open.read_capability(code, value)?;
                visit(code, value);
            }
        }
        Ok(open)
    }

    pub fn decode_capabilities(mut bytes: &[u8]) -> Result<Self> {
        let mut open = Self::default();
        while !bytes.is_empty() {
            let (code, value) = read_parameter(&mut bytes, false)?;
            open.read_capability(code, value)?;
        }
        Ok(open)
    }

    pub fn read_capability(&mut self, code: u8, mut value: &[u8]) -> Result<()> {
        match code {
            capability::MULTIPROTOCOL => {
                let [a, b, _, safi] = number(&mut value)?;
                let family = AddressFamily {
                    afi: u16::from_be_bytes([a, b]),
                    safi,
                };
                if !self.families.contains(&family) {
                    self.families.push(family);
                }
            }
            capability::ROUTE_REFRESH | capability::LEGACY_ROUTE_REFRESH => {
                self.route_refresh = true
            }
            capability::EXTENDED_NEXT_HOP => {
                while !value.is_empty() {
                    let afi = u16::from_be_bytes(number(&mut value)?);
                    let safi = u8::try_from(word(&mut value)?)?;
                    let nh = u16::from_be_bytes(number(&mut value)?);
                    self.extended_next_hop
                        .push((AddressFamily { afi, safi }, nh));
                }
            }
            capability::ROLE => {
                let [role] = number(&mut value)?;
                ensure!(role <= role::PEER, "invalid BGP role");
                self.role = Some(role);
            }
            capability::FOUR_OCTET_ASN => {
                let asn = u32::from_be_bytes(number(&mut value)?);
                ensure!(
                    !self.four_octet_asns || self.asn == asn,
                    "conflicting four-octet ASNs"
                );
                self.asn = asn;
                self.four_octet_asns = true;
            }
            capability::ADD_PATH => {
                while !value.is_empty() {
                    let family = AddressFamily::read(&mut value)?;
                    let [mode] = number(&mut value)?;
                    ensure!(
                        (add_path::RECEIVE..=add_path::BOTH).contains(&mode),
                        "invalid Add-Path direction"
                    );
                    self.add_path.push((family, mode));
                }
            }
            _ => {
                self.unknown.push(Capability {
                    code,
                    value: value.to_vec(),
                });
                return Ok(());
            }
        }
        ensure!(value.is_empty(), "invalid OPEN capability {code} length");
        Ok(())
    }

    /// Construct typed capability values independently of how they are grouped
    /// into OPEN optional parameters. Packet generators may preserve wire order.
    pub fn capabilities(&self) -> Result<Vec<Capability>> {
        let mut caps = Vec::new();
        for family in &self.families {
            caps.push(Capability {
                code: capability::MULTIPROTOCOL,
                value: family.with_reserved().to_vec(),
            });
        }
        if self.route_refresh {
            caps.push(Capability {
                code: capability::ROUTE_REFRESH,
                value: vec![],
            });
        }
        for chunk in self
            .extended_next_hop
            .chunks(usize::from(u8::MAX) / capability::NEXT_HOP_TUPLE_LEN)
        {
            let mut value = Vec::new();
            for (family, nh) in chunk {
                value.extend(family.with_reserved());
                value.extend(nh.to_be_bytes());
            }
            caps.push(Capability {
                code: capability::EXTENDED_NEXT_HOP,
                value,
            });
        }
        if let Some(role) = self.role {
            ensure!(role <= role::PEER, "invalid BGP role");
            caps.push(Capability {
                code: capability::ROLE,
                value: vec![role],
            });
        }
        if self.four_octet_asns {
            caps.push(Capability {
                code: capability::FOUR_OCTET_ASN,
                value: self.asn.to_be_bytes().to_vec(),
            });
        }
        for chunk in self
            .add_path
            .chunks(usize::from(u8::MAX) / capability::ADD_PATH_TUPLE_LEN)
        {
            let mut value = Vec::new();
            for (family, mode) in chunk {
                ensure!(
                    (add_path::RECEIVE..=add_path::BOTH).contains(mode),
                    "invalid Add-Path direction"
                );
                value.extend(family.bytes());
                value.push(*mode);
            }
            caps.push(Capability {
                code: capability::ADD_PATH,
                value,
            });
        }
        caps.extend_from_slice(&self.unknown);
        Ok(caps)
    }

    /// OPEN with all capabilities inside one optional parameter. Preserve the
    /// two-octet field even when a four-octet capability supplies the real ASN.
    pub fn encode_packed(&self, asn: u16, caps: &[Capability]) -> Result<Vec<u8>> {
        crate::frame(crate::message::OPEN, &self.body(asn, caps, true)?)
    }

    pub(crate) fn encode(&self) -> Result<Vec<u8>> {
        let asn = match u16::try_from(self.asn) {
            Ok(asn) => asn,
            Err(_) if self.four_octet_asns => AS_TRANS,
            Err(_) => bail!("ASN requires four-octet capability"),
        };
        self.body(asn, &self.capabilities()?, false)
    }

    fn body(&self, asn: u16, caps: &[Capability], packed: bool) -> Result<Vec<u8>> {
        let mut out = vec![VERSION];
        out.extend(asn.to_be_bytes());
        out.extend(self.hold_time.to_be_bytes());
        out.extend(self.router_id.octets());
        let parameters = if packed {
            usize::from(!caps.is_empty())
        } else {
            caps.len()
        };
        let size = parameters * PARAMETER_HEADER_LEN
            + caps
                .iter()
                .map(|cap| cap.value.len() + CAPABILITY_HEADER_LEN)
                .sum::<usize>();
        let extended = size > usize::from(u8::MAX);
        if extended {
            out.extend([u8::MAX, EXTENDED_PARAMETERS]);
            out.extend(u16::try_from(size + parameters)?.to_be_bytes());
        } else {
            out.push(size as u8);
        }
        for group in caps.chunks(if packed { caps.len().max(1) } else { 1 }) {
            out.push(CAPABILITIES_PARAMETER);
            let len = group
                .iter()
                .map(|cap| cap.value.len() + CAPABILITY_HEADER_LEN)
                .sum::<usize>();
            if extended {
                out.extend(u16::try_from(len)?.to_be_bytes());
            } else {
                out.push(u8::try_from(len)?);
            }
            for cap in group {
                out.extend([cap.code, u8::try_from(cap.value.len())?]);
                out.extend_from_slice(&cap.value);
            }
        }
        Ok(out)
    }
}
