//! RPKI-RTR wire assignments and encoding for RFC 6810, RFC 8210 and
//! the two supported 8210bis ASPA layouts. All integers are big-endian.
use crate::store::model::{Aspa, Delta, Record, Roa};
use std::net::IpAddr;

pub const V0: u8 = 0;
pub const V1: u8 = 1;
pub const V2: u8 = 2;

const SERIAL_NOTIFY: u8 = 0;
const SERIAL_QUERY: u8 = 1;
const RESET_QUERY: u8 = 2;
const CACHE_RESPONSE: u8 = 3;
const IPV4_PREFIX: u8 = 4;
const IPV6_PREFIX: u8 = 6;
const END_OF_DATA: u8 = 7;
const CACHE_RESET: u8 = 8;
const ROUTER_KEY: u8 = 9;
const ERROR_REPORT: u8 = 10;
const ASPA: u8 = 11;

const RESERVED: u16 = 0;
const PADDING: u8 = 0;
pub const HEADER_BYTES: usize = 8;
pub(super) const BODY_WORD_BYTES: usize = size_of::<u32>();
const SERIAL_BYTES: usize = BODY_WORD_BYTES;
const ASN_BYTES: usize = size_of::<u32>();
const PREFIX_FIELDS_BYTES: usize = 4; // flags, prefix length, maximum length, padding
const LEGACY_FIELDS_BYTES: usize = 4; // flags, AFI, provider count
const ERROR_LENGTH_BYTES: usize = BODY_WORD_BYTES;
pub const SKI_BYTES: usize = 20;
const MAX_PDU_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_SPKI_BYTES: usize = MAX_PDU_BYTES - HEADER_BYTES - SKI_BYTES - ASN_BYTES;
pub const MAX_PROVIDER_ASNS: usize = (MAX_PDU_BYTES - HEADER_BYTES - ASN_BYTES) / ASN_BYTES;
// Draft-10 has an explicit, unsigned 16-bit Provider AS Count field.
pub const MAX_LEGACY_PROVIDER_ASNS: usize = u16::MAX as usize;

// Stored AFI flags form a bitmask. A legacy PDU carries a single AFI index.
pub const AFI_IPV4: u8 = 0x01;
pub const AFI_IPV6: u8 = 0x02;
const LEGACY_IPV4: u8 = 0;
const LEGACY_IPV6: u8 = 1;

#[repr(u16)]
#[derive(Debug)]
pub(super) enum ErrorCode {
    CorruptData = 0,
    Internal = 1,
    UnsupportedVersion = 4,
    UnsupportedPdu = 5,
    UnexpectedVersion = 8,
}

#[derive(Clone, Copy, PartialEq)]
#[repr(u8)]
pub(super) enum Action {
    Withdraw = 0,
    Announce = 1,
}

impl Action {
    fn header_field(self) -> u16 {
        u16::from_be_bytes([self as u8, PADDING])
    }
}

#[derive(Debug)]
pub(super) enum Request {
    Reset {
        version: u8,
    },
    Serial {
        version: u8,
        session_id: u16,
        serial: u32,
    },
    ErrorReport {
        code: u16,
        encapsulated_bytes: u32,
    },
    Unsupported(u8),
    Malformed,
}

pub(super) struct Header {
    version: u8,
    kind: u8,
    field: u16,
    pub body_bytes: usize,
}

impl Header {
    pub fn decode(bytes: [u8; HEADER_BYTES]) -> Option<Self> {
        let [version, kind, field_hi, field_lo, a, b, c, d] = bytes;
        let length = u32::from_be_bytes([a, b, c, d]) as usize;
        (HEADER_BYTES..=MAX_PDU_BYTES)
            .contains(&length)
            .then(|| Self {
                version,
                kind,
                field: u16::from_be_bytes([field_hi, field_lo]),
                body_bytes: length - HEADER_BYTES,
            })
    }

    // Only the first body word is needed for a query or diagnostic.
    pub fn request(self, body: &[u8]) -> Request {
        let word = body
            .first_chunk::<BODY_WORD_BYTES>()
            .copied()
            .map(u32::from_be_bytes);
        match (self.kind, word) {
            (RESET_QUERY, _) => Request::Reset {
                version: self.version,
            },
            (SERIAL_QUERY, Some(serial)) => Request::Serial {
                version: self.version,
                session_id: self.field,
                serial,
            },
            (ERROR_REPORT, Some(encapsulated_bytes)) => Request::ErrorReport {
                code: self.field,
                encapsulated_bytes,
            },
            (SERIAL_QUERY | ERROR_REPORT, None) => Request::Malformed,
            _ => Request::Unsupported(self.kind),
        }
    }
}

fn header(dst: &mut Vec<u8>, version: u8, kind: u8, field: u16, body_bytes: usize) {
    let length = HEADER_BYTES + body_bytes;
    dst.extend([version, kind]);
    dst.extend(field.to_be_bytes());
    dst.extend((length as u32).to_be_bytes());
}

pub(super) fn error(version: u8, code: ErrorCode) -> Vec<u8> {
    // No encapsulated PDU or text. Each has a zero 32-bit length.
    let mut dst = Vec::new();
    header(
        &mut dst,
        version,
        ERROR_REPORT,
        code as u16,
        2 * ERROR_LENGTH_BYTES,
    );
    dst.extend([0; 2 * ERROR_LENGTH_BYTES]);
    dst
}

#[derive(Clone, Copy)]
pub(super) struct Encoder {
    pub version: u8,
    pub session_id: u16,
    pub legacy_aspa: bool,
    pub intervals_seconds: [u32; 3],
}

impl Encoder {
    pub fn cache_response(self) -> Vec<u8> {
        let mut dst = Vec::new();
        header(&mut dst, self.version, CACHE_RESPONSE, self.session_id, 0);
        dst
    }

    pub fn cache_reset(self) -> Vec<u8> {
        let mut dst = Vec::new();
        header(&mut dst, self.version, CACHE_RESET, RESERVED, 0);
        dst
    }

    pub fn notify(self, serial: u32) -> Vec<u8> {
        let mut dst = Vec::new();
        header(
            &mut dst,
            self.version,
            SERIAL_NOTIFY,
            self.session_id,
            SERIAL_BYTES,
        );
        dst.extend(serial.to_be_bytes());
        dst
    }

    pub fn end_of_data(self, serial: u32) -> Vec<u8> {
        let intervals = if self.version >= V1 {
            &self.intervals_seconds[..]
        } else {
            &[]
        };
        let mut dst = Vec::new();
        let body_bytes = SERIAL_BYTES + size_of_val(intervals);
        header(
            &mut dst,
            self.version,
            END_OF_DATA,
            self.session_id,
            body_bytes,
        );
        dst.extend(serial.to_be_bytes());
        for value in intervals {
            dst.extend(value.to_be_bytes());
        }
        dst
    }

    pub fn delta(self, dst: &mut Vec<u8>, delta: &Delta) -> Result<(), &'static str> {
        match delta {
            Delta::Announce(record) => self.record(dst, record, Action::Announce),
            Delta::Withdraw(record) => self.record(dst, record, Action::Withdraw),
            Delta::Replace(old, new) if self.version >= V2 => {
                self.aspa(dst, new, Action::Announce)?;
                // Latest ASPA replaces the whole customer. Legacy must withdraw
                // only those address families that disappeared in the update.
                if self.legacy_aspa {
                    let removed = legacy_mask(old) & !legacy_mask(new);
                    self.legacy_aspa(dst, old, Action::Withdraw, removed)?;
                }
                Ok(())
            }
            Delta::Replace(..) => Ok(()),
        }
    }

    pub fn record(
        self,
        dst: &mut Vec<u8>,
        record: &Record,
        action: Action,
    ) -> Result<(), &'static str> {
        match record {
            Record::Roa(roa) => self.prefix(dst, roa, action),
            Record::RouterKey(key) if self.version >= V1 => {
                if key.spki.len() > MAX_SPKI_BYTES {
                    return Err("Router Key SPKI 超过 RTR PDU 长度限制");
                }
                let body_bytes = SKI_BYTES + ASN_BYTES + key.spki.len();
                header(
                    dst,
                    self.version,
                    ROUTER_KEY,
                    action.header_field(),
                    body_bytes,
                );
                dst.extend(key.ski);
                dst.extend(key.asn.to_be_bytes());
                dst.extend_from_slice(&key.spki);
            }
            Record::Aspa(aspa) if self.version >= V2 => self.aspa(dst, aspa, action)?,
            _ => {}
        }
        Ok(())
    }

    fn prefix(self, dst: &mut Vec<u8>, roa: &Roa, action: Action) {
        let (kind, addr_bytes) = match roa.ip {
            IpAddr::V4(addr) => (IPV4_PREFIX, addr.octets().len()),
            IpAddr::V6(addr) => (IPV6_PREFIX, addr.octets().len()),
        };
        let body_bytes = PREFIX_FIELDS_BYTES + addr_bytes + ASN_BYTES;
        header(dst, self.version, kind, RESERVED, body_bytes);
        dst.extend([action as u8, roa.mask, roa.max_length, PADDING]);
        match roa.ip {
            IpAddr::V4(addr) => dst.extend(addr.octets()),
            IpAddr::V6(addr) => dst.extend(addr.octets()),
        }
        dst.extend(roa.asn.to_be_bytes());
    }

    fn aspa(self, dst: &mut Vec<u8>, aspa: &Aspa, action: Action) -> Result<(), &'static str> {
        if self.legacy_aspa {
            return self.legacy_aspa(dst, aspa, action, legacy_mask(aspa));
        }
        let providers = providers(aspa, action);
        if providers.len() > MAX_PROVIDER_ASNS {
            return Err("ASPA Provider AS 数量超过 RTR PDU 长度限制");
        }
        let body_bytes = ASN_BYTES + size_of_val(providers);
        header(dst, self.version, ASPA, action.header_field(), body_bytes);
        append_asns(dst, aspa.customer_asn, providers);
        Ok(())
    }

    fn legacy_aspa(
        self,
        dst: &mut Vec<u8>,
        aspa: &Aspa,
        action: Action,
        mask: u8,
    ) -> Result<(), &'static str> {
        let providers = providers(aspa, action);
        let count = u16::try_from(providers.len())
            .map_err(|_| "旧版 ASPA 的 Provider AS 数量超过 65535")?;
        let body_bytes = LEGACY_FIELDS_BYTES + ASN_BYTES + size_of_val(providers);
        for (flag, family) in [(AFI_IPV4, LEGACY_IPV4), (AFI_IPV6, LEGACY_IPV6)] {
            if mask & flag != 0 {
                header(dst, self.version, ASPA, RESERVED, body_bytes);
                dst.extend([action as u8, family]);
                dst.extend(count.to_be_bytes());
                append_asns(dst, aspa.customer_asn, providers);
            }
        }
        Ok(())
    }
}

fn providers(aspa: &Aspa, action: Action) -> &[u32] {
    match action {
        Action::Announce => &aspa.provider_asns,
        Action::Withdraw => &[],
    }
}

fn legacy_mask(aspa: &Aspa) -> u8 {
    match aspa.afi_flags & (AFI_IPV4 | AFI_IPV6) {
        0 => AFI_IPV4,
        mask => mask,
    }
}

fn append_asns(dst: &mut Vec<u8>, customer: u32, providers: &[u32]) {
    dst.reserve(ASN_BYTES + size_of_val(providers));
    dst.extend(customer.to_be_bytes());
    for asn in providers {
        dst.extend(asn.to_be_bytes());
    }
}
