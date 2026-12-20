//! Tonic owns HTTP/2, gRPC framing, deadlines, compression and trailers. The
//! codec deliberately keeps the original protobuf bytes for the message log.
use super::*;
use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
    Engine,
};
use bytes::{Buf, BufMut};
use tonic::{
    codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder},
    metadata::{Ascii, Binary, KeyAndValueRef, MetadataKey, MetadataMap, MetadataValue},
    Code, Status,
};

#[derive(Clone, Copy)]
pub(super) struct Raw;

impl Codec for Raw {
    type Encode = Bytes;
    type Decode = Bytes;
    type Encoder = Self;
    type Decoder = Self;
    fn encoder(&mut self) -> Self {
        *self
    }
    fn decoder(&mut self) -> Self {
        *self
    }
}
impl Encoder for Raw {
    type Item = Bytes;
    type Error = Status;
    fn encode(&mut self, item: Bytes, dst: &mut EncodeBuf<'_>) -> Result<(), Status> {
        dst.put(item);
        Ok(())
    }
}
impl Decoder for Raw {
    type Item = Bytes;
    type Error = Status;
    fn decode(&mut self, src: &mut DecodeBuf<'_>) -> Result<Option<Bytes>, Status> {
        Ok(Some(src.copy_to_bytes(src.remaining())))
    }
}

fn reserved(key: &str) -> bool {
    key.starts_with("grpc-")
        || matches!(
            key,
            "te" | "content-type"
                | "host"
                | "connection"
                | "content-length"
                | "transfer-encoding"
                | "upgrade"
        )
}

pub(super) fn request_metadata(input: &Value) -> Result<MetadataMap> {
    let mut map = MetadataMap::new();
    for entry in input.as_array().into_iter().flatten() {
        let key = text(&entry["key"]).to_ascii_lowercase();
        if entry["enabled"] == false || key.is_empty() {
            continue;
        }
        ensure!(
            !reserved(&key)
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')),
            "gRPC metadata 名称无效或已保留"
        );
        let value = match &entry["value"] {
            Value::Null => String::new(),
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        if key.ends_with("-bin") {
            let bytes = STANDARD
                .decode(&value)
                .or_else(|_| STANDARD_NO_PAD.decode(&value))
                .map_err(|_| anyhow!("二进制 metadata 须使用 Base64"))?;
            map.append_bin(
                key.parse::<MetadataKey<Binary>>()?,
                MetadataValue::from_bytes(&bytes),
            );
        } else {
            map.append(key.parse::<MetadataKey<Ascii>>()?, value.parse()?);
        }
    }
    Ok(map)
}

/// Apply the same redaction rule to persisted configuration, incoming request
/// metadata and response headers/trailers, including vendor-specific prefixes.
pub fn sensitive(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase().replace(['-', '_', '.'], "");
    [
        "auth",
        "cookie",
        "password",
        "passwd",
        "passphrase",
        "token",
        "secret",
        "credential",
        "apikey",
        "accesskey",
        "privatekey",
        "sessionid",
        "bearer",
    ]
    .iter()
    .any(|s| normalized.contains(s))
}

pub(super) fn metadata(map: &MetadataMap) -> Value {
    let mut output = json!({});
    for entry in map.iter() {
        let key = match &entry {
            KeyAndValueRef::Ascii(name, _) => name.as_str(),
            KeyAndValueRef::Binary(name, _) => name.as_str(),
        };
        if reserved(key) || output.get(key).is_some() {
            continue;
        }
        let value = if sensitive(key) {
            "[REDACTED]".to_owned()
        } else {
            match entry {
                KeyAndValueRef::Ascii(_, v) => v.to_str().unwrap_or_default().to_owned(),
                KeyAndValueRef::Binary(_, v) => {
                    v.to_bytes().map(|b| STANDARD.encode(b)).unwrap_or_default()
                }
            }
        };
        output[key] = Value::String(value);
    }
    output
}

pub(super) fn code_name(code: Code) -> &'static str {
    match code {
        Code::Ok => "OK",
        Code::Cancelled => "CANCELLED",
        Code::Unknown => "UNKNOWN",
        Code::InvalidArgument => "INVALID_ARGUMENT",
        Code::DeadlineExceeded => "DEADLINE_EXCEEDED",
        Code::NotFound => "NOT_FOUND",
        Code::AlreadyExists => "ALREADY_EXISTS",
        Code::PermissionDenied => "PERMISSION_DENIED",
        Code::ResourceExhausted => "RESOURCE_EXHAUSTED",
        Code::FailedPrecondition => "FAILED_PRECONDITION",
        Code::Aborted => "ABORTED",
        Code::OutOfRange => "OUT_OF_RANGE",
        Code::Unimplemented => "UNIMPLEMENTED",
        Code::Internal => "INTERNAL",
        Code::Unavailable => "UNAVAILABLE",
        Code::DataLoss => "DATA_LOSS",
        Code::Unauthenticated => "UNAUTHENTICATED",
    }
}
