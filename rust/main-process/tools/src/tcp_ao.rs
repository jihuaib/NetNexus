//! Offline TCP-AO calculator. Never reads the listener's authentication profiles.
use aes::Aes128;
use anyhow::{bail, ensure, Context, Result};
use cmac::Cmac;
use hmac::{Hmac, Mac};
use md5::Md5;
use netnexus_wire::network::{ip, ipv4, ipv6, ports, tcp};
use serde::Deserialize;
use serde_json::{json, Value};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};
use sm3::Sm3;
use zeroize::Zeroizing;

const HEX_RADIX: u32 = 16;
const AES_128_KEY_BYTES: usize = 16;
const MAC_96_BYTES: usize = 12;
const TCP_AO_KDF_LABEL: &[u8] = b"\x01TCP-AO";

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

fn isn(value: &Value, captured: &[u8]) -> Result<[u8; size_of::<u32>()]> {
    let field = value.as_str().map(str::trim);
    if value.is_null() || field == Some("") {
        return Ok(captured.try_into()?);
    }
    let parsed = match field {
        Some(s) => match s.strip_prefix("0x") {
            Some(hex) => u32::from_str_radix(hex, HEX_RADIX).ok(),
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
    let version = ip::version(*bytes.first().context("IP 报文长度不足")?);
    let (addresses, offset, end) = match version {
        ipv4::VERSION => {
            ensure!(bytes.len() >= ipv4::MIN_HEADER_LEN, "IPv4 报文长度不足");
            let ihl = ipv4::header_len(bytes[ipv4::VERSION_IHL.start]);
            ensure!(ihl >= ipv4::MIN_HEADER_LEN, "IPv4 头部长度非法");
            ensure!(bytes[ipv4::PROTOCOL.start] == ip::TCP, "IPv4 协议不是 TCP");
            (
                &bytes[ipv4::ADDRESSES],
                ihl,
                u16::from_be_bytes(bytes[ipv4::TOTAL_LENGTH].try_into()?) as usize,
            )
        }
        ipv6::VERSION => {
            ensure!(bytes.len() >= ipv6::HEADER_LEN, "IPv6 报文长度不足");
            let end = ipv6::HEADER_LEN
                + u16::from_be_bytes(bytes[ipv6::PAYLOAD_LENGTH].try_into()?) as usize;
            ensure!(bytes.len() >= end, "IPv6 载荷不完整");
            let (mut next, mut offset) = (bytes[ipv6::NEXT_HEADER.start], ipv6::HEADER_LEN);
            while matches!(
                next,
                ip::HOP_BY_HOP
                    | ip::ROUTING
                    | ip::FRAGMENT
                    | ip::AUTHENTICATION
                    | ip::DESTINATION_OPTIONS
                    | ip::MOBILITY
                    | ip::HIP
                    | ip::SHIM6
            ) {
                ensure!(
                    offset + ipv6::EXTENSION_PREFIX_LEN <= end,
                    "IPv6 扩展头部解析越界"
                );
                let units = bytes[offset + ipv6::EXTENSION_LENGTH_OFFSET] as usize;
                let len = match next {
                    ip::FRAGMENT => ipv6::FRAGMENT_HEADER_LEN,
                    ip::AUTHENTICATION => (units + ipv6::AH_EXCLUDED_WORDS) * size_of::<u32>(),
                    _ => (units + 1) * ipv6::EXTENSION_UNIT_BYTES,
                };
                next = bytes[offset];
                offset += len;
                ensure!(offset <= end, "IPv6 扩展头部超出载荷范围");
            }
            ensure!(next == ip::TCP, "IPv6 上层协议不是 TCP");
            (&bytes[ipv6::ADDRESSES], offset, end)
        }
        _ => bail!("不支持的 IP 版本号"),
    };
    let segment = bytes
        .get(offset..end)
        .filter(|s| s.len() >= tcp::MIN_HEADER_LEN)
        .context("TCP 段长度不足")?;
    let mut pseudo_header = addresses.to_vec();
    if version == ipv4::VERSION {
        pseudo_header.extend_from_slice(&[0, ip::TCP]);
        pseudo_header.extend_from_slice(&(segment.len() as u16).to_be_bytes());
    } else {
        pseudo_header.extend_from_slice(&(segment.len() as u32).to_be_bytes());
        pseudo_header.extend_from_slice(&[0, 0, 0, ip::TCP]);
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
    let end = tcp::header_len(segment[tcp::OFFSET_FLAGS.start]);
    ensure!(
        (tcp::MIN_HEADER_LEN..=segment.len()).contains(&end),
        "TCP Data Offset 非法"
    );
    message.extend_from_slice(&segment[..tcp::CHECKSUM.start]);
    message.extend_from_slice(&0u16.to_be_bytes());
    message.extend_from_slice(&segment[tcp::URGENT_POINTER]);
    let mut options = &segment[tcp::MIN_HEADER_LEN..end];
    let mut mac_len = None;
    while let Some(&kind) = options.first() {
        let len = match kind {
            tcp::OPTION_END => options.len(),
            tcp::OPTION_NOP => size_of::<u8>(),
            _ => {
                let len = *options
                    .get(tcp::OPTION_LENGTH_OFFSET)
                    .context("TCP 选项缺少长度")? as usize;
                ensure!(
                    (tcp::OPTION_HEADER_LEN..=options.len()).contains(&len),
                    "TCP 选项长度无效"
                );
                len
            }
        };
        if kind == tcp::OPTION_AUTHENTICATION {
            ensure!(len >= tcp::AUTH_OPTION_HEADER_LEN, "TCP-AO 选项过短");
            mac_len.get_or_insert(len - tcp::AUTH_OPTION_HEADER_LEN);
            message.extend_from_slice(&options[..tcp::AUTH_OPTION_HEADER_LEN]);
            message.resize(message.len() + len - tcp::AUTH_OPTION_HEADER_LEN, 0);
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
        "aes-cmac" if key.len() == AES_128_KEY_BYTES => aes(key, message),
        "aes-cmac" => aes(&Zeroizing::new(aes(&[0; AES_128_KEY_BYTES], key)), message),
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
    const MD5_OR_CMAC_BITS: u16 = 128;
    const SHA1_BITS: u16 = 160;
    const SHA256_OR_SM3_BITS: u16 = 256;
    const SHA384_BITS: u16 = 384;
    const SHA512_BITS: u16 = 512;
    let bits: u16 = match algorithm {
        "md5" | "hmac-md5" | "aes-cmac" => MD5_OR_CMAC_BITS,
        "sha1" | "hmac-sha1" | "hmac-sha1-20" => SHA1_BITS,
        "sha256" | "sm3" | "hmac-sha256" | "hmac-sm3" => SHA256_OR_SM3_BITS,
        "hmac-sha384" => SHA384_BITS,
        "hmac-sha512" => SHA512_BITS,
        _ => bail!("不支持的 TCP-AO 算法"),
    };
    let mut context = TCP_AO_KDF_LABEL.to_vec();
    context.extend_from_slice(packet.addresses);
    context.extend_from_slice(&segment[ports::BOTH]);
    context.extend_from_slice(&isn(&input.isn_a, &segment[tcp::SEQUENCE])?);
    context.extend_from_slice(&isn(&input.isn_b, &segment[tcp::ACKNOWLEDGEMENT])?);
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
        _ => MAC_96_BYTES,
    });
    Ok(json!({
        "ipVersion": ip::version(bytes[0]),
        "pseudoHeaderHex": hex::encode_upper(packet.pseudo_header),
        "messageHex": hex::encode_upper(message),
        "trafficKeyHex": derived.as_ref().map(|k| hex::encode_upper(k.as_slice())),
        "mac": hex::encode_upper(&full),
        "mac96": hex::encode_upper(&full[..len.min(full.len())]),
        "macLen": len
    }))
}
