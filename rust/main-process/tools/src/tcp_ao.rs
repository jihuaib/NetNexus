//! Offline TCP-AO calculator. Never reads the listener's authentication profiles.
use aes::Aes128;
use anyhow::{bail, ensure, Context, Result};
use cmac::Cmac;
use hmac::{Hmac, Mac};
use md5::Md5;
use serde::Deserialize;
use serde_json::{json, Value};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};
use sm3::Sm3;
use zeroize::Zeroizing;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Input {
    key: String,
    ip_packet: String,
    algorithm: String,
    #[serde(default)]
    sne: String,
    #[serde(default)]
    isn_a: Value,
    #[serde(default)]
    isn_b: Value,
    #[serde(default)]
    skip_kdf: bool,
    #[serde(default)]
    include_other_options: bool,
    #[serde(default)]
    include_pseudo_header: bool,
}

fn decode(text: &str) -> Result<Vec<u8>> {
    let bytes: Vec<_> = text
        .bytes()
        .filter(|b| !b.is_ascii_whitespace() && *b != b':')
        .collect();
    hex::decode(bytes).context("请输入有效的十六进制数据")
}

fn isn(value: &Value, captured: &[u8]) -> Result<[u8; 4]> {
    let field = value.as_str().map(str::trim);
    if value.is_null() || field == Some("") {
        return Ok(captured.try_into()?);
    }
    let parsed = match field {
        Some(s) => match s.strip_prefix("0x") {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => s.parse::<u32>().ok(),
        },
        None => value.as_u64().and_then(|n| n.try_into().ok()),
    };
    Ok(parsed
        .context("ISN 必须是十进制或 0x 十六进制的 32 位无符号整数")?
        .to_be_bytes())
}

struct Packet<'a> {
    addresses: &'a [u8],
    segment: &'a [u8],
    pseudo_header: Vec<u8>,
}

fn packet(bytes: &[u8]) -> Result<Packet<'_>> {
    let version = bytes.first().context("IP 报文长度不足")? >> 4;
    let (addresses, offset, end) = match version {
        4 => {
            ensure!(bytes.len() >= 20, "IPv4 报文长度不足");
            let ihl = (bytes[0] as usize & 15) * 4;
            ensure!(ihl >= 20, "IPv4 头部长度非法");
            ensure!(bytes[9] == 6, "IPv4 协议不是 TCP");
            (
                &bytes[12..20],
                ihl,
                u16::from_be_bytes([bytes[2], bytes[3]]) as usize,
            )
        }
        6 => {
            ensure!(bytes.len() >= 40, "IPv6 报文长度不足");
            let end = 40 + u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
            ensure!(bytes.len() >= end, "IPv6 载荷不完整");
            let (mut next, mut offset) = (bytes[6], 40);
            while matches!(next, 0 | 43 | 44 | 51 | 60 | 135 | 139 | 140) {
                ensure!(offset + 2 <= end, "IPv6 扩展头部解析越界");
                let units = bytes[offset + 1] as usize;
                let len = match next {
                    44 => 8,
                    51 => (units + 2) * 4,
                    _ => (units + 1) * 8,
                };
                next = bytes[offset];
                offset += len;
                ensure!(offset <= end, "IPv6 扩展头部超出载荷范围");
            }
            ensure!(next == 6, "IPv6 上层协议不是 TCP");
            (&bytes[8..40], offset, end)
        }
        _ => bail!("不支持的 IP 版本号"),
    };
    let segment = bytes
        .get(offset..end)
        .filter(|s| s.len() >= 20)
        .context("TCP 段长度不足")?;
    let mut pseudo_header = addresses.to_vec();
    if version == 4 {
        pseudo_header.extend_from_slice(&[0, 6]);
        pseudo_header.extend_from_slice(&(segment.len() as u16).to_be_bytes());
    } else {
        pseudo_header.extend_from_slice(&(segment.len() as u32).to_be_bytes());
        pseudo_header.extend_from_slice(&[0, 0, 0, 6]);
    }
    Ok(Packet {
        addresses,
        segment,
        pseudo_header,
    })
}

// Keep the captured data offset and pseudo-header length even when other options are excluded.
fn append_segment(
    message: &mut Vec<u8>,
    segment: &[u8],
    include_other: bool,
) -> Result<Option<usize>> {
    let end = (segment[12] >> 4) as usize * 4;
    ensure!((20..=segment.len()).contains(&end), "TCP Data Offset 非法");
    message.extend_from_slice(&segment[..16]);
    message.extend_from_slice(&[0, 0]);
    message.extend_from_slice(&segment[18..20]);
    let mut options = &segment[20..end];
    let mut mac_len = None;
    while let Some(&kind) = options.first() {
        let len = match kind {
            0 => options.len(),
            1 => 1,
            _ => {
                let len = *options.get(1).context("TCP 选项缺少长度")? as usize;
                ensure!((2..=options.len()).contains(&len), "TCP 选项长度无效");
                len
            }
        };
        if kind == 29 {
            ensure!(len >= 4, "TCP-AO 选项过短");
            mac_len.get_or_insert(len - 4);
            message.extend_from_slice(&options[..4]);
            message.resize(message.len() + len - 4, 0);
        } else if include_other {
            message.extend_from_slice(&options[..len]);
        }
        options = &options[len..];
    }
    message.extend_from_slice(&segment[end..]);
    Ok(mac_len)
}

fn mac(algorithm: &str, key: &[u8], message: &[u8]) -> Result<Vec<u8>> {
    fn finish(mut mac: impl Mac, message: &[u8]) -> Vec<u8> {
        mac.update(message);
        mac.finalize().into_bytes().to_vec()
    }
    fn aes(key: &[u8], message: &[u8]) -> Vec<u8> {
        finish(
            Cmac::<Aes128>::new_from_slice(key).expect("normalized AES-128 key"),
            message,
        )
    }
    macro_rules! hmac {
        ($digest:ty) => {
            finish(
                Hmac::<$digest>::new_from_slice(key).expect("HMAC accepts any key length"),
                message,
            )
        };
    }
    Ok(match algorithm {
        "hmac-sha1" | "hmac-sha1-20" => hmac!(Sha1),
        "hmac-md5" => hmac!(Md5),
        "hmac-sha256" => hmac!(Sha256),
        "hmac-sha384" => hmac!(Sha384),
        "hmac-sha512" => hmac!(Sha512),
        "hmac-sm3" => hmac!(Sm3),
        "aes-cmac" if key.len() == 16 => aes(key, message),
        "aes-cmac" => aes(&Zeroizing::new(aes(&[0; 16], key)), message),
        "md5" => Md5::new()
            .chain_update(message)
            .chain_update(key)
            .finalize()
            .to_vec(),
        "sha1" => Sha1::new()
            .chain_update(message)
            .chain_update(key)
            .finalize()
            .to_vec(),
        "sha256" => Sha256::new()
            .chain_update(message)
            .chain_update(key)
            .finalize()
            .to_vec(),
        "sm3" => Sm3::new()
            .chain_update(message)
            .chain_update(key)
            .finalize()
            .to_vec(),
        _ => bail!("不支持的 TCP-AO 算法"),
    })
}

pub fn calculate(input: Value) -> Result<Value> {
    let input: Input = serde_json::from_value(input).context("TCP-AO 参数无效")?;
    let key = Zeroizing::new(input.key);
    ensure!(!key.is_empty(), "密钥不能为空");
    let bytes = decode(&input.ip_packet)?;
    let packet = packet(&bytes)?;
    let mut message = decode(&input.sne)?;
    if input.include_pseudo_header {
        message.extend_from_slice(&packet.pseudo_header);
    }
    let segment = packet.segment;
    let packet_len = append_segment(&mut message, segment, input.include_other_options)?;
    let algorithm = input.algorithm.as_str();
    let bits: u16 = match algorithm {
        "md5" | "hmac-md5" | "aes-cmac" => 128,
        "sha1" | "hmac-sha1" | "hmac-sha1-20" => 160,
        "sha256" | "sm3" | "hmac-sha256" | "hmac-sm3" => 256,
        "hmac-sha384" => 384,
        "hmac-sha512" => 512,
        _ => bail!("不支持的 TCP-AO 算法"),
    };
    let mut context = b"\x01TCP-AO".to_vec();
    context.extend_from_slice(packet.addresses);
    context.extend_from_slice(&segment[..4]);
    context.extend_from_slice(&isn(&input.isn_a, &segment[4..8])?);
    context.extend_from_slice(&isn(&input.isn_b, &segment[8..12])?);
    context.extend_from_slice(&bits.to_be_bytes());
    let derived = if input.skip_kdf {
        None
    } else {
        Some(Zeroizing::new(mac(algorithm, key.as_bytes(), &context)?))
    };
    let effective_key = derived.as_ref().map_or(key.as_bytes(), |k| k.as_slice());
    let full = mac(algorithm, effective_key, &message)?;
    let len = packet_len.unwrap_or(match algorithm {
        "md5" | "sha1" | "sha256" | "sm3" | "hmac-sha1-20" => full.len(),
        _ => 12,
    });
    Ok(json!({
        "ipVersion": bytes[0] >> 4,
        "pseudoHeaderHex": hex::encode_upper(packet.pseudo_header),
        "messageHex": hex::encode_upper(message),
        "trafficKeyHex": derived.as_ref().map(|k| hex::encode_upper(k.as_slice())),
        "mac": hex::encode_upper(&full),
        "mac96": hex::encode_upper(&full[..len.min(full.len())]),
        "macLen": len
    }))
}
