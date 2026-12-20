use anyhow::{bail, ensure, Context, Result};
use chrono::DateTime;
use serde_json::Value;
use std::{collections::HashSet, net::IpAddr};

const SHA1_BYTES: u8 = 20;
const SHA256_BYTES: u8 = 32;
const AES128_KEY_BYTES: usize = 16;
const CMAC_BYTES: u8 = 16;
const MIN_MAC_BYTES: u8 = 4;
const DEFAULT_MAC_BYTES: u8 = 12;
const DEFAULT_KEY_ID: u8 = 1;

// Accepted timestamp formats are YYYY-MM-DDTHH:MM[:SS[.sss]] with a zone,
// or Unix seconds/milliseconds from the renderer.
const DATE_END: usize = "YYYY-MM-DD".len();
const MINUTES_END: usize = "YYYY-MM-DDTHH:MM".len();
const FRACTION_DIGITS: usize = 3;
const NANOS_PER_SECOND: u32 = 1_000_000_000;
const JS_MAX_SAFE_INTEGER: u64 = (1 << f64::MANTISSA_DIGITS) - 1;
const MILLIS_THRESHOLD: u64 = 10_000_000_000;
const MILLIS_PER_SECOND: u64 = 1000;

// No Debug, Display or owned secrets: parsing and matching must not duplicate
// credentials into long-lived state or include them in an error chain.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) struct Profile<'a> {
    pub network: IpAddr,
    pub prefix: u8,
    pub auth: Authentication<'a>,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) enum Authentication<'a> {
    Md5(&'a [u8]),
    StaticAo(&'a [u8], Ao),
    Scheduled,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(PartialEq, Eq)]
pub(super) struct Ao {
    pub algorithm: &'static str,
    pub send_id: u8,
    pub receive_id: u8,
    pub mac_length: u8,
}

fn masked(address: IpAddr, bits: u8) -> IpAddr {
    match address {
        IpAddr::V4(ip) => (u32::from(ip)
            & u32::MAX
                .checked_shl(u32::BITS - u32::from(bits))
                .unwrap_or(0))
        .to_be_bytes()
        .into(),
        IpAddr::V6(ip) => (u128::from(ip)
            & u128::MAX
                .checked_shl(u128::BITS - u32::from(bits))
                .unwrap_or(0))
        .to_be_bytes()
        .into(),
    }
}
impl Profile<'_> {
    pub fn contains(&self, address: IpAddr) -> bool {
        address.is_ipv6() == self.network.is_ipv6() && masked(address, self.prefix) == self.network
    }
}

fn network(peer: &str) -> Result<(IpAddr, u8)> {
    let (text, prefix) = match peer.trim().split_once('/') {
        Some((address, bits)) => {
            ensure!(
                !bits.is_empty() && bits.bytes().all(|b| b.is_ascii_digit()),
                "无效的 TCP 对端前缀"
            );
            (
                address,
                Some(bits.parse::<u8>().context("无效的 TCP 对端前缀")?),
            )
        }
        None => (peer.trim(), None),
    };
    let addr = text.parse::<IpAddr>().context("无效的 TCP 对端地址")?;
    ensure!(
        !matches!(addr,IpAddr::V6(ip) if ip.to_ipv4_mapped().is_some()),
        "TCP 认证不支持 IPv4 映射地址"
    );
    let max = if addr.is_ipv4() {
        u32::BITS as u8
    } else {
        u128::BITS as u8
    };
    let bits = prefix.unwrap_or(max);
    ensure!(
        bits <= max && masked(addr, bits) == addr,
        "TCP 认证需要规范 CIDR 网络地址"
    );
    Ok((addr, bits))
}

fn byte(value: &Value, default: u8) -> Result<u8> {
    match value {
        Value::Null => Ok(default),
        Value::String(text) if text.is_empty() => Ok(default),
        Value::String(text) => text
            .parse::<u8>()
            .context("TCP-AO 参数必须是 0 到 255 的整数"),
        _ => u8::try_from(value.as_u64().context("无效的 TCP-AO 参数")?)
            .context("TCP-AO 参数超出范围"),
    }
}

pub(super) fn ao(key: &Value, secret: &[u8]) -> Result<Ao> {
    let (algorithm, max) = match &key["algorithm"] {
        Value::Null => ("hmac(sha1)", SHA1_BYTES),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "hmac(sha1)" => ("hmac(sha1)", SHA1_BYTES),
            "hmac(sha256)" => ("hmac(sha256)", SHA256_BYTES),
            "cmac(aes)" => {
                ensure!(
                    secret.len() == AES128_KEY_BYTES,
                    "AES-128-CMAC 必须使用 16 字节密钥"
                );
                ("cmac(aes128)", CMAC_BYTES)
            }
            _ => bail!("不支持的 TCP-AO 算法"),
        },
        _ => bail!("无效的 TCP-AO 算法"),
    };
    let mac_length = byte(&key["macLength"], DEFAULT_MAC_BYTES)?;
    ensure!(
        (MIN_MAC_BYTES..=max).contains(&mac_length),
        "TCP-AO MAC 长度超出算法范围"
    );
    Ok(Ao {
        algorithm,
        send_id: byte(&key["sndId"], DEFAULT_KEY_ID)?,
        receive_id: byte(&key["rcvId"], DEFAULT_KEY_ID)?,
        mac_length,
    })
}

pub(super) fn profiles(config: &Value) -> Result<Option<Vec<Profile<'_>>>> {
    ensure!(config.is_object(), "TCP 认证配置无效");
    let is_ao = match config.get("authType") {
        Some(v) if v == "tcp-ao" => true,
        Some(v) if v == "tcp-md5" => false,
        Some(v) if v == "none" => return Ok(None),
        None if config.get("profiles").is_none() => return Ok(None),
        _ => bail!("未知的 TCP 认证方式"),
    };
    let items = config["profiles"]
        .as_array()
        .context("缺少 TCP 认证 Profile")?;
    ensure!(
        (1..=crate::MAX_PROFILES).contains(&items.len()),
        "必须配置 1 至 32 个 TCP 认证 Profile"
    );
    let mut out: Vec<Profile<'_>> = Vec::with_capacity(items.len());
    for item in items {
        let (network, prefix) = network(item["peer"].as_str().context("缺少 TCP 认证对端")?)?;
        let auth = if is_ao {
            key_ring(item)?
        } else {
            Authentication::Md5(secret(item)?)
        };
        let profile = Profile {
            network,
            prefix,
            auth,
        };
        ensure!(
            out.iter()
                .all(|p| !p.contains(network) && !profile.contains(p.network)),
            "TCP 认证 Profile 对端网段重叠"
        );
        out.push(profile);
    }
    Ok(Some(out))
}

pub(super) fn secret(key: &Value) -> Result<&[u8]> {
    let bytes = key["key"].as_str().context("缺少 TCP 认证密钥")?.as_bytes();
    ensure!(
        (1..=crate::MAX_KEY_BYTES).contains(&bytes.len()) && !bytes.contains(&0),
        "TCP 认证密钥需为 1 至 80 字节且不含 NUL"
    );
    Ok(bytes)
}

// The profile format accepts Unix seconds, Unix milliseconds or a timestamp
// with an explicit time zone. Missing start/end bounds mean -/+ infinity.
pub(super) fn timestamp(value: &Value, unbounded: u64) -> Result<u64> {
    if value.is_null() || value == "" || value == 0 || value == "0" {
        return Ok(unbounded);
    }
    let numeric = match value {
        Value::Number(n) => n.as_u64().context("无效的 TCP-AO 时间戳")?,
        Value::String(s) if s.trim().bytes().all(|b| b.is_ascii_digit()) => {
            s.trim().parse::<u64>().context("无效的 TCP-AO 时间戳")?
        }
        Value::String(s) => {
            let text = s.trim();
            let bytes = text.as_bytes();
            ensure!(
                bytes.get(DATE_END) == Some(&b'T') && bytes.is_ascii() && bytes.len() > MINUTES_END,
                "TCP-AO 时间需要带时区的 ISO 8601 格式"
            );
            let zoned = if matches!(bytes[MINUTES_END], b'Z' | b'+' | b'-') {
                format!("{}:00{}", &text[..MINUTES_END], &text[MINUTES_END..])
            } else {
                text.to_owned()
            };
            if let Some((_, fraction)) = zoned.split_once('.') {
                ensure!(
                    (1..=FRACTION_DIGITS)
                        .contains(&fraction.bytes().take_while(u8::is_ascii_digit).count()),
                    "TCP-AO 时间精度最多为毫秒"
                );
            }
            let date =
                DateTime::parse_from_rfc3339(&zoned).context("无效的 TCP-AO 时间或缺少时区")?;
            ensure!(
                date.timestamp() > 0 && date.timestamp_subsec_nanos() < NANOS_PER_SECOND,
                "无效的 TCP-AO 时间"
            );
            return Ok(date.timestamp() as u64);
        }
        _ => bail!("无效的 TCP-AO 时间"),
    };
    ensure!(
        (1..=JS_MAX_SAFE_INTEGER).contains(&numeric),
        "TCP-AO 时间超出范围"
    );
    Ok(if numeric > MILLIS_THRESHOLD {
        numeric / MILLIS_PER_SECOND
    } else {
        numeric
    })
}

pub(super) fn validate_windows(profile: &Value, now: u64) -> Result<()> {
    let mut windows = Vec::new();
    for key in profile["keys"].as_array().context("缺少 TCP-AO 密钥")? {
        let end = timestamp(&key["sendEnd"], u64::MAX)?;
        if end > now {
            windows.push((timestamp(&key["sendStart"], 0)?, end));
        }
    }
    windows.sort_unstable();
    ensure!(
        windows.first().is_some_and(|&(start, _)| start <= now),
        "TCP-AO 当前没有发送有效的密钥"
    );
    ensure!(
        windows.windows(2).all(|w| w[0].1 == w[1].0),
        "TCP-AO 后续发送窗口必须首尾相接"
    );
    Ok(())
}

fn key_ring(item: &Value) -> Result<Authentication<'_>> {
    let keys = item["keys"].as_array().context("缺少 TCP-AO 密钥")?;
    ensure!(
        (1..=crate::MAX_KEYS_PER_PROFILE).contains(&keys.len()),
        "每个 TCP-AO Profile 需要 1 至 16 把密钥"
    );
    let mut ids = HashSet::new();
    let mut send_ids = HashSet::new();
    let mut receive_ids = HashSet::new();
    let mut windows = Vec::new();
    let mut result = Authentication::Scheduled;
    for key in keys {
        let secret = secret(key)?;
        let ao = ao(key, secret)?;
        if let Some(id) = key.get("id") {
            let id = id.as_str().context("无效的 TCP-AO 密钥标识")?;
            ensure!(
                !id.is_empty() && ids.insert(id),
                "TCP-AO 密钥标识无效或重复"
            );
        }
        ensure!(
            send_ids.insert(ao.send_id) && receive_ids.insert(ao.receive_id),
            "TCP-AO 发送或接收 Key ID 重复"
        );
        let accept_start = timestamp(&key["acceptStart"], 0)?;
        let send_start = timestamp(&key["sendStart"], 0)?;
        let send_end = timestamp(&key["sendEnd"], u64::MAX)?;
        let accept_end = timestamp(&key["acceptEnd"], u64::MAX)?;
        ensure!(
            accept_start <= send_start && send_start < send_end && send_end <= accept_end,
            "TCP-AO 密钥时间应满足接收开始 ≤ 发送开始 < 发送结束 ≤ 接收结束"
        );
        windows.push((send_start, send_end));
        if keys.len() == 1 && send_start == 0 && send_end == u64::MAX {
            result = Authentication::StaticAo(secret, ao);
        }
    }
    windows.sort_unstable();
    ensure!(
        windows.windows(2).all(|w| w[0].1 <= w[1].0),
        "同一 TCP-AO Profile 的密钥发送时间不能重叠"
    );
    Ok(result)
}

// Never install a scheduled key as if it were valid indefinitely. Reject the
// entire selection before changing any socket, including the other family.
pub(super) fn active(config: &Value) -> Result<Option<Vec<Profile<'_>>>> {
    let profiles = profiles(config)?;
    ensure!(
        !profiles
            .iter()
            .flatten()
            .any(|p| matches!(p.auth, Authentication::Scheduled)),
        "当前 TCP-AO 监听仅支持每个 Profile 一把无时间限制的静态密钥，不支持定时轮换"
    );
    Ok(profiles)
}
