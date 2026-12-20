//! Definite-length BER for the community SNMP messages used by the demo.
use anyhow::{ensure, Context, Result};

pub const V1: i32 = 0;
pub const V2C: i32 = 1;
pub const GET: u8 = 0xa0;
pub const GET_NEXT: u8 = 0xa1;
pub const RESPONSE: u8 = 0xa2;
pub const SET: u8 = 0xa3;
pub const TRAP: u8 = 0xa4;
pub const GET_BULK: u8 = 0xa5;
pub const TRAP_V2: u8 = 0xa7;

const SEQUENCE: u8 = 0x30;
pub const INTEGER: u8 = 0x02;
pub const OCTETS: u8 = 0x04;
pub const NULL: u8 = 0x05;
const OBJECT_ID: u8 = 0x06;
pub const IP_ADDRESS: u8 = 0x40;
pub const GAUGE: u8 = 0x42;
pub const TIMETICKS: u8 = 0x43;
pub const NO_SUCH_OBJECT: u8 = 0x80;
pub const NO_SUCH_INSTANCE: u8 = 0x81;
pub const END_OF_MIB_VIEW: u8 = 0x82;

pub const NO_ERROR: i32 = 0;
pub const TOO_BIG: i32 = 1;
pub const BAD_VALUE: i32 = 3;
pub const NO_ACCESS: i32 = 6;
pub const WRONG_TYPE: i32 = 7;

const LONG_FORM: u8 = 0x80;
const SIGN_BIT: u8 = 0x80;
const CONTINUATION: u8 = 0x80;
const ARC_RADIX: u64 = 128;
const ROOT_RADIX: u64 = 40;
const MAX_ROOT: u64 = 2;
const MAX_OID_ARCS: usize = 128;
pub const MAX_DATAGRAM: usize = 65_507;

pub type Oid = Vec<u32>;

pub fn dotted(oid: &[u32]) -> String {
    oid.iter().map(u32::to_string).collect::<Vec<_>>().join(".")
}

#[derive(Clone)]
pub struct Value {
    pub tag: u8,
    pub data: Vec<u8>,
}

impl Value {
    pub fn number(tag: u8, n: i32) -> Self {
        let bytes = n.to_be_bytes();
        let mut data = bytes.as_slice();
        while let [first, second, ..] = data {
            let pad = if second & SIGN_BIT == 0 { 0 } else { u8::MAX };
            if *first != pad {
                break;
            }
            data = &data[1..];
        }
        Self {
            tag,
            data: data.to_vec(),
        }
    }

    pub fn octets(text: &str) -> Self {
        Self {
            tag: OCTETS,
            data: text.as_bytes().to_vec(),
        }
    }

    pub fn empty(tag: u8) -> Self {
        Self { tag, data: vec![] }
    }

    pub fn oid(arcs: &[u32]) -> Self {
        fn arc(bytes: &mut Vec<u8>, n: u64) {
            if n >= ARC_RADIX {
                arc(bytes, n / ARC_RADIX);
                *bytes.last_mut().unwrap() |= CONTINUATION;
            }
            bytes.push((n % ARC_RADIX) as u8);
        }
        let mut data = Vec::new();
        arc(
            &mut data,
            u64::from(arcs[0]) * ROOT_RADIX + u64::from(arcs[1]),
        );
        for &n in &arcs[2..] {
            arc(&mut data, n.into());
        }
        Self {
            tag: OBJECT_ID,
            data,
        }
    }

    pub fn numeric(&self) -> Result<i32> {
        integer(&self.data)
    }

    pub fn encode(&self, out: &mut Vec<u8>) {
        tlv(out, self.tag, &self.data);
    }
}

pub struct Binding {
    pub oid: Oid,
    pub value: Value,
}

impl Binding {
    pub fn new(oid: &[u32], value: Value) -> Self {
        Self {
            oid: oid.to_vec(),
            value,
        }
    }
}

fn tlv(out: &mut Vec<u8>, tag: u8, bytes: &[u8]) {
    out.push(tag);
    if bytes.len() < LONG_FORM as usize {
        out.push(bytes.len() as u8);
    } else {
        let len = bytes.len().to_be_bytes();
        let n = len.iter().position(|&byte| byte != 0).unwrap();
        out.push(LONG_FORM | (len.len() - n) as u8);
        out.extend_from_slice(&len[n..]);
    }
    out.extend_from_slice(bytes);
}

pub fn message(
    version: i32,
    community: &[u8],
    pdu_type: u8,
    mut header: Vec<u8>,
    bindings: &[Binding],
) -> Vec<u8> {
    let mut list = Vec::new();
    for binding in bindings {
        let mut entry = Vec::new();
        Value::oid(&binding.oid).encode(&mut entry);
        binding.value.encode(&mut entry);
        tlv(&mut list, SEQUENCE, &entry);
    }
    tlv(&mut header, SEQUENCE, &list);
    let mut body = Vec::new();
    Value::number(INTEGER, version).encode(&mut body);
    tlv(&mut body, OCTETS, community);
    tlv(&mut body, pdu_type, &header);
    let mut result = Vec::new();
    tlv(&mut result, SEQUENCE, &body);
    result
}

pub fn pdu_header(id: i32, status: i32, index: i32) -> Vec<u8> {
    let mut bytes = Vec::new();
    for value in [id, status, index] {
        Value::number(INTEGER, value).encode(&mut bytes);
    }
    bytes
}

fn integer(bytes: &[u8]) -> Result<i32> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= size_of::<i32>(),
        "invalid SNMP Integer32"
    );
    let pad = if bytes[0] & SIGN_BIT == 0 { 0 } else { u8::MAX };
    let mut result = [pad; size_of::<i32>()];
    result[size_of::<i32>() - bytes.len()..].copy_from_slice(bytes);
    Ok(i32::from_be_bytes(result))
}

fn decode_oid(bytes: &[u8]) -> Result<Oid> {
    ensure!(
        !bytes.is_empty() && bytes[bytes.len() - 1] & CONTINUATION == 0,
        "incomplete OID"
    );
    let mut result = Vec::new();
    let mut arc = 0_u64;
    for &b in bytes {
        arc = arc * ARC_RADIX + u64::from(b & !CONTINUATION);
        ensure!(
            arc <= u64::from(u32::MAX) + MAX_ROOT * ROOT_RADIX,
            "OID arc too large"
        );
        if b & CONTINUATION == 0 {
            if result.is_empty() {
                let root = (arc / ROOT_RADIX).min(MAX_ROOT);
                result.push(root as u32);
                arc -= root * ROOT_RADIX;
            }
            ensure!(result.len() < MAX_OID_ARCS, "OID too long");
            result.push(u32::try_from(arc)?);
            arc = 0;
        }
    }
    Ok(result)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8> {
        let (b, rest) = self.0.split_first().context("truncated BER header")?;
        self.0 = rest;
        Ok(*b)
    }

    fn read(&mut self, expected: u8) -> Result<&'a [u8]> {
        ensure!(self.byte()? == expected, "unexpected BER tag");
        let first = self.byte()?;
        let len = if first & LONG_FORM == 0 {
            first as usize
        } else {
            let count = (first & !LONG_FORM) as usize;
            ensure!(
                (1..=size_of::<usize>()).contains(&count),
                "invalid BER length"
            );
            let mut len = 0;
            for _ in 0..count {
                len = (len << u8::BITS) | self.byte()? as usize;
            }
            len
        };
        let (data, rest) = self
            .0
            .split_at_checked(len)
            .context("truncated BER content")?;
        self.0 = rest;
        Ok(data)
    }

    fn number(&mut self) -> Result<i32> {
        integer(self.read(INTEGER)?)
    }

    fn last(&mut self, tag: u8) -> Result<Reader<'a>> {
        let inner = self.read(tag)?;
        ensure!(self.0.is_empty(), "unexpected trailing SNMP bytes");
        Ok(Reader(inner))
    }
}

pub struct Request<'a> {
    pub version: i32,
    pub community: &'a [u8],
    pub kind: u8,
    pub id: i32,
    pub non_repeaters: usize,
    pub repetitions: usize,
    pub bindings: Vec<Binding>,
}

impl<'a> Request<'a> {
    pub fn decode(input: &'a [u8]) -> Result<Self> {
        let mut body = Reader(input).last(SEQUENCE)?;
        let version = body.number()?;
        ensure!(matches!(version, V1 | V2C), "expected SNMPv1 or SNMPv2c");
        let community = body.read(OCTETS)?;
        let kind = *body.0.first().context("missing SNMP PDU")?;
        ensure!(
            matches!(kind, GET | GET_NEXT | SET | GET_BULK),
            "unsupported SNMP operation"
        );
        let mut pdu = body.last(kind)?;
        let id = pdu.number()?;
        let non_repeaters = pdu.number()?.max(0) as usize;
        let repetitions = pdu.number()?.max(0) as usize;
        let mut list = pdu.last(SEQUENCE)?;
        let mut bindings = Vec::new();
        while !list.0.is_empty() {
            let mut entry = Reader(list.read(SEQUENCE)?);
            let oid = decode_oid(entry.read(OBJECT_ID)?)?;
            let tag = *entry.0.first().context("missing SNMP value")?;
            let data = entry.last(tag)?.0.to_vec();
            bindings.push(Binding {
                oid,
                value: Value { tag, data },
            });
        }
        Ok(Self {
            version,
            community,
            kind,
            id,
            non_repeaters,
            repetitions,
            bindings,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snmp::mib::{Mib, ENTRY, WRITABLE_NAME};

    #[test]
    fn rejects_truncated_packets_and_decodes_large_oids_and_long_form_lengths() {
        let oid = [2, u32::MAX, 127, 128, 16384, u32::MAX];
        let packet = message(
            V2C,
            b"public",
            SET,
            pdu_header(-9, 0, 0),
            &[Binding::new(&oid, Value::octets(&"a".repeat(300)))],
        );
        for i in 0..packet.len() {
            assert!(Request::decode(&packet[..i]).is_err());
        }
        let decoded = Request::decode(&packet).unwrap();
        assert_eq!(decoded.id, -9);
        assert_eq!(decoded.bindings[0].oid, oid);
        assert_eq!(decoded.bindings[0].value.data.len(), 300);
    }

    #[test]
    fn invalid_status_rolls_back_the_entire_set() {
        let mut mib = Mib::new();
        let status = [ENTRY, &[3, 2]].concat();
        let packet = message(
            V2C,
            b"public",
            SET,
            pdu_header(1, 0, 0),
            &[
                Binding::new(WRITABLE_NAME, Value::octets("rollback")),
                Binding::new(&status, Value::number(INTEGER, 4)),
            ],
        );
        let (_, response) = mib.handle(&Request::decode(&packet).unwrap(), true);
        assert_eq!(response["errorStatus"], BAD_VALUE);
        assert_eq!(response["errorIndex"], 2);
        let get = message(
            V1,
            b"public",
            GET,
            pdu_header(2, 0, 0),
            &[
                Binding::new(WRITABLE_NAME, Value::empty(NULL)),
                Binding::new(&status, Value::empty(NULL)),
            ],
        );
        let (_, response) = mib.handle(&Request::decode(&get).unwrap(), true);
        assert_eq!(response["varbinds"][0]["value"], "initial-name");
        assert_eq!(response["varbinds"][1]["value"], 1);
    }

    #[test]
    fn get_bulk_interleaves_columns_and_uses_numeric_index_order() {
        let mut mib = Mib::new();
        let input =
            [2, 4].map(|column| Binding::new(&[ENTRY, &[column]].concat(), Value::empty(NULL)));
        let get = message(V2C, b"public", GET_BULK, pdu_header(5, 0, 7), &input);
        let (_, response) = mib.handle(&Request::decode(&get).unwrap(), true);
        let rows = response["varbinds"].as_array().unwrap();
        assert_eq!(rows.len(), 7);
        assert_eq!(rows[1]["type"], GAUGE);
        assert_eq!(rows[6]["value"], "wan0");
        assert_eq!(rows[6]["rowIndex"][0], 10);
    }

    #[test]
    fn maximum_trap_has_two_standard_and_five_hundred_custom_bindings() {
        let packet = crate::snmp::trap::v2(500).unwrap();
        assert!(packet.len() < MAX_DATAGRAM);
        let mut body = Reader(&packet).last(SEQUENCE).unwrap();
        assert_eq!(body.number().unwrap(), V2C);
        assert_eq!(body.read(OCTETS).unwrap(), b"public");
        let mut pdu = body.last(TRAP_V2).unwrap();
        let _ = pdu.number().unwrap();
        assert_eq!(pdu.number().unwrap(), 0);
        assert_eq!(pdu.number().unwrap(), 0);
        let mut list = pdu.last(SEQUENCE).unwrap();
        let mut count = 0;
        while !list.0.is_empty() {
            list.read(SEQUENCE).unwrap();
            count += 1;
        }
        assert_eq!(count, 502);
    }
}
