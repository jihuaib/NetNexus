//! RFC 2865, 2866, 2869, 3162 and 5176 packet framing and authenticators.
pub mod client;
mod codes;
pub use codes::*;
use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use serde_json::{json, Value};
use std::net::{Ipv4Addr, Ipv6Addr};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const AUTHENTICATOR_BYTES: usize = 16;
const HEADER_PREFIX_BYTES: usize = 4; // Code, Identifier, Length
const HEADER_BYTES: usize = HEADER_PREFIX_BYTES + AUTHENTICATOR_BYTES;
const MAX_PACKET_BYTES: usize = 4096;
const ATTR_HEADER_BYTES: usize = 2;
pub const MAX_VALUE_BYTES: usize = u8::MAX as usize - ATTR_HEADER_BYTES;
const VENDOR_HEADER_BYTES: usize = size_of::<u32>() + ATTR_HEADER_BYTES;
pub const MAX_PASSWORD_BYTES: usize = 128;
const EMPTY_AUTHENTICATOR: [u8; AUTHENTICATOR_BYTES] = [0; AUTHENTICATOR_BYTES];

#[derive(Clone, Copy)]
pub struct Attribute<'a> {
    pub kind: u8,
    pub bytes: &'a [u8],
    offset: usize,
}

impl Attribute<'_> {
    pub fn integer(self) -> Option<u32> {
        self.bytes.try_into().ok().map(u32::from_be_bytes)
    }

    pub fn text(self) -> String {
        match self.kind {
            NAS_IP_ADDRESS | FRAMED_IP_ADDRESS | FRAMED_IP_NETMASK => {
                <[u8; size_of::<Ipv4Addr>()]>::try_from(self.bytes)
                    .map(Ipv4Addr::from)
                    .map(|ip| ip.to_string())
                    .unwrap_or_default()
            }
            NAS_IPV6_ADDRESS => <[u8; size_of::<Ipv6Addr>()]>::try_from(self.bytes)
                .map(Ipv6Addr::from)
                .map(|ip| ip.to_string())
                .unwrap_or_default(),
            FRAMED_IPV6_PREFIX => decode_prefix(self.bytes).unwrap_or_default(),
            _ => String::from_utf8_lossy(self.bytes)
                .trim_end_matches('\0')
                .to_owned(),
        }
    }

    fn summary(self) -> Value {
        let value = match self.kind {
            // These may contain passwords, keys or authentication tokens. Even
            // the encoded values must stay inside the protocol worker.
            USER_PASSWORD
            | CHAP_PASSWORD
            | TUNNEL_PASSWORD
            | EAP_MESSAGE
            | STATE
            | MESSAGE_AUTHENTICATOR
            | CHAP_CHALLENGE
            | VENDOR_SPECIFIC => json!("***"),
            USER_NAME
            | NAS_IDENTIFIER
            | REPLY_MESSAGE
            | CALLING_STATION_ID
            | CALLED_STATION_ID
            | ACCT_SESSION_ID
            | ACCT_MULTI_SESSION_ID
            | NAS_PORT_ID
            | FILTER_ID
            | NAS_IP_ADDRESS
            | FRAMED_IP_ADDRESS
            | FRAMED_IP_NETMASK
            | NAS_IPV6_ADDRESS
            | FRAMED_IPV6_PREFIX => json!(self.text()),
            NAS_PORT | SERVICE_TYPE | FRAMED_PROTOCOL | SESSION_TIMEOUT | IDLE_TIMEOUT
            | ACCT_STATUS_TYPE | ERROR_CAUSE => json!(self.integer()),
            _ => json!(hex::encode(self.bytes)),
        };
        json!({"type":self.kind, "name":attribute_name(self.kind), "value":value})
    }
}

fn decode_prefix(bytes: &[u8]) -> Option<String> {
    let [0, bits, prefix @ ..] = bytes else {
        return None;
    };
    let mut address = [0; size_of::<Ipv6Addr>()];
    if *bits > Ipv6Addr::BITS as u8 || prefix.len() < usize::from(*bits).div_ceil(u8::BITS as usize)
    {
        return None;
    }
    address.get_mut(..prefix.len())?.copy_from_slice(prefix);
    Some(format!("{}/{bits}", Ipv6Addr::from(address)))
}

pub fn encode_prefix(prefix: &str) -> Option<Vec<u8>> {
    let (ip, length) = prefix.split_once('/')?;
    let bits = length.parse::<u8>().ok()?;
    let address = ip.parse::<Ipv6Addr>().ok()?.octets();
    let mut result = vec![0, bits];
    result.extend_from_slice(address.get(..usize::from(bits).div_ceil(u8::BITS as usize))?);
    Some(result)
}

/// Encoded response attributes, prevalidated once for each configured user.
#[derive(Clone, Default)]
pub struct Attributes(Vec<u8>);

impl Attributes {
    pub fn push(&mut self, kind: u8, bytes: &[u8]) -> Result<(), &'static str> {
        if bytes.len() > MAX_VALUE_BYTES {
            return Err("RADIUS 属性超长");
        }
        let length = bytes.len() + ATTR_HEADER_BYTES;
        if self.0.len() + length + HEADER_BYTES > MAX_PACKET_BYTES {
            return Err("RADIUS 响应报文超长");
        }
        self.0.extend_from_slice(&[kind, length as u8]);
        self.0.extend_from_slice(bytes);
        Ok(())
    }

    pub fn vendor(&mut self, vendor: u32, kind: u8, bytes: &[u8]) -> Result<(), &'static str> {
        if vendor == 0 || kind == 0 || bytes.len() > MAX_VALUE_BYTES - VENDOR_HEADER_BYTES {
            return Err("RADIUS 厂商属性无效");
        }
        let mut value = vendor.to_be_bytes().to_vec();
        value.extend_from_slice(&[kind, (bytes.len() + ATTR_HEADER_BYTES) as u8]);
        value.extend_from_slice(bytes);
        self.push(VENDOR_SPECIFIC, &value)
    }
}

pub struct Packet<'a> {
    pub code: u8,
    pub id: u8,
    pub raw: &'a [u8],
    pub attrs: Vec<Attribute<'a>>,
}

impl<'a> Packet<'a> {
    pub fn parse(datagram: &'a [u8]) -> Result<Self, &'static str> {
        let &[code, id, hi, lo, ..] = datagram else {
            return Err("RADIUS 报文头不完整");
        };
        let length = usize::from(u16::from_be_bytes([hi, lo]));
        if !(HEADER_BYTES..=MAX_PACKET_BYTES).contains(&length) {
            return Err("RADIUS 报文长度无效");
        }
        // Ignore UDP padding outside the declared RADIUS packet.
        let raw = datagram.get(..length).ok_or("RADIUS 报文截断")?;
        let mut attrs = Vec::new();
        let mut offset = HEADER_BYTES;
        while offset < length {
            let &[kind, size, ..] = &raw[offset..] else {
                return Err("RADIUS 属性头不完整");
            };
            let end = offset + usize::from(size);
            offset += ATTR_HEADER_BYTES;
            let bytes = raw.get(offset..end).ok_or("RADIUS 属性长度无效")?;
            match kind {
                NAS_IP_ADDRESS | FRAMED_IP_ADDRESS | FRAMED_IP_NETMASK | NAS_PORT
                | SERVICE_TYPE | ACCT_STATUS_TYPE | SESSION_TIMEOUT | IDLE_TIMEOUT
                    if bytes.len() != size_of::<u32>() =>
                {
                    return Err("RADIUS 数值或地址属性长度无效")
                }
                NAS_IPV6_ADDRESS if bytes.len() != size_of::<Ipv6Addr>() => {
                    return Err("RADIUS IPv6 地址长度无效")
                }
                FRAMED_IPV6_PREFIX if decode_prefix(bytes).is_none() => {
                    return Err("RADIUS IPv6 前缀无效")
                }
                _ => {}
            }
            attrs.push(Attribute {
                kind,
                bytes,
                offset,
            });
            offset = end;
        }
        Ok(Self {
            code,
            id,
            raw,
            attrs,
        })
    }

    pub fn all(&self, kind: u8) -> impl Iterator<Item = Attribute<'a>> + '_ {
        self.attrs.iter().copied().filter(move |a| a.kind == kind)
    }

    pub fn value(&self, kind: u8) -> Option<&'a [u8]> {
        self.all(kind).next().map(|a| a.bytes)
    }

    pub fn integer(&self, kind: u8) -> Option<u32> {
        self.all(kind).next()?.integer()
    }

    pub fn text(&self, kind: u8) -> String {
        self.all(kind)
            .next()
            .map(Attribute::text)
            .unwrap_or_default()
    }

    pub fn summary(&self) -> Value {
        Value::Array(self.attrs.iter().copied().map(Attribute::summary).collect())
    }

    fn authenticator(&self) -> &'a [u8] {
        &self.raw[HEADER_PREFIX_BYTES..HEADER_BYTES]
    }

    pub fn verify(&self, secret: &[u8], require_mac: bool) -> Result<(), &'static str> {
        let access = self.code == ACCESS_REQUEST;
        if !access {
            let expected = Md5::new()
                .chain_update(&self.raw[..HEADER_PREFIX_BYTES])
                .chain_update(EMPTY_AUTHENTICATOR)
                .chain_update(&self.raw[HEADER_BYTES..])
                .chain_update(secret)
                .finalize();
            if !bool::from(self.authenticator().ct_eq(&expected)) {
                return Err("Request Authenticator 校验失败");
            }
        }
        let mut fields = self.all(MESSAGE_AUTHENTICATOR);
        let Some(field) = fields.next() else {
            return if access && require_mac {
                Err("缺少 Message-Authenticator")
            } else {
                Ok(())
            };
        };
        if field.bytes.len() != AUTHENTICATOR_BYTES || fields.next().is_some() {
            return Err("Message-Authenticator 属性无效");
        }
        let mut data = self.raw.to_vec();
        if !access {
            data[HEADER_PREFIX_BYTES..HEADER_BYTES].fill(0);
        }
        data[field.offset..field.offset + AUTHENTICATOR_BYTES].fill(0);
        mac(secret, &data)
            .verify_slice(field.bytes)
            .map_err(|_| "Message-Authenticator 校验失败")
    }

    pub fn verify_pap(&self, secret: &[u8], password: &str) -> bool {
        let Some(cipher) = self.value(USER_PASSWORD) else {
            return false;
        };
        if cipher.is_empty()
            || cipher.len() > MAX_PASSWORD_BYTES
            || !cipher.len().is_multiple_of(AUTHENTICATOR_BYTES)
            || password.len() > cipher.len()
        {
            return false;
        }
        let mut previous = self.authenticator();
        let mut expected = Zeroizing::new([0; MAX_PASSWORD_BYTES]);
        expected[..password.len()].copy_from_slice(password.as_bytes());
        let (chunks, _) = cipher.as_chunks::<AUTHENTICATOR_BYTES>();
        let (blocks, _) = expected.as_chunks_mut::<AUTHENTICATOR_BYTES>();
        for (chunk, block) in chunks.iter().zip(blocks) {
            let mask = Md5::new()
                .chain_update(secret)
                .chain_update(previous)
                .finalize();
            for (byte, pad) in block.iter_mut().zip(mask) {
                *byte ^= pad;
            }
            previous = chunk;
        }
        bool::from(cipher.ct_eq(&expected[..cipher.len()]))
    }

    pub fn verify_chap(&self, password: &str) -> bool {
        let Some((id, response)) = self.value(CHAP_PASSWORD).and_then(|v| v.split_first()) else {
            return false;
        };
        let challenge = self
            .value(CHAP_CHALLENGE)
            .unwrap_or_else(|| self.authenticator());
        let expected = Md5::new()
            .chain_update([*id])
            .chain_update(password.as_bytes())
            .chain_update(challenge)
            .finalize();
        bool::from(response.ct_eq(&expected))
    }

    pub fn respond(
        &self,
        code: u8,
        mut attrs: Attributes,
        secret: &[u8],
    ) -> Result<Vec<u8>, &'static str> {
        for proxy in self.all(PROXY_STATE) {
            attrs.push(PROXY_STATE, proxy.bytes)?;
        }
        let include_mac = self.value(MESSAGE_AUTHENTICATOR).is_some();
        if include_mac {
            attrs.push(MESSAGE_AUTHENTICATOR, &EMPTY_AUTHENTICATOR)?;
        }
        let length = HEADER_BYTES + attrs.0.len();
        let mut response = Vec::with_capacity(length);
        response.extend_from_slice(&[code, self.id]);
        response.extend_from_slice(&(length as u16).to_be_bytes());
        response.extend_from_slice(self.authenticator());
        response.extend_from_slice(&attrs.0);
        if include_mac {
            let tag = mac(secret, &response).finalize().into_bytes();
            response[length - AUTHENTICATOR_BYTES..].copy_from_slice(&tag);
        }
        let digest = Md5::new()
            .chain_update(&response)
            .chain_update(secret)
            .finalize();
        response[HEADER_PREFIX_BYTES..HEADER_BYTES].copy_from_slice(&digest);
        Ok(response)
    }
}

fn mac(secret: &[u8], bytes: &[u8]) -> Hmac<Md5> {
    let mut mac = Hmac::<Md5>::new_from_slice(secret).expect("HMAC accepts variable length keys");
    mac.update(bytes);
    mac
}
