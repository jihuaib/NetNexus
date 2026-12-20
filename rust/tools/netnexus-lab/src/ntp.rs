//! One UDP socket per measurement, with local send/receive times in milliseconds.
use crate::transfer_utils::{flag, option, port};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use std::{
    io::ErrorKind,
    net::{Ipv4Addr, Ipv6Addr, ToSocketAddrs, UdpSocket},
    num::NonZeroU64,
    time::Duration,
};

const NTP_EPOCH_MS: i64 = 2_208_988_800_000;
const FRACTION_UNIT: i64 = 1 << u32::BITS;
const SHORT_UNIT: i64 = 1 << u16::BITS;
const SECOND_MS: i64 = 1000;
const DEFAULT_PORT: &str = "123";
const HEADER: usize = 48;
const FLAGS: usize = 0;
const STRATUM: usize = 1;
const POLL: usize = 2;
const PRECISION: usize = 3;
const ROOT_DELAY: usize = 4;
const ROOT_DISPERSION: usize = 8;
const REFERENCE_ID: usize = 12;
const REFERENCE: usize = 16;
const ORIGINATE: usize = 24;
const RECEIVE: usize = 32;
const TRANSMIT: usize = 40;
const VERSION_SHIFT: u8 = 3;
const MODE_MASK: u8 = 0b111;
const MODE_CLIENT: u8 = 3;
const QUERY_POLL: u8 = 4;
const QUERY_PRECISION: i8 = -20;
const MODE_NAMES: [&str; 8] = [
    "Reserved",
    "Sym Active",
    "Sym Passive",
    "Client",
    "Server",
    "Broadcast",
    "Control",
    "Private",
];
const RULE: &str = "============================================================";

fn request(sent: i64, version: u8) -> [u8; HEADER] {
    let mut buf = [0; HEADER];
    buf[FLAGS] = version << VERSION_SHIFT | MODE_CLIENT;
    buf[POLL] = QUERY_POLL;
    buf[PRECISION] = QUERY_PRECISION as u8;
    let ms = sent + NTP_EPOCH_MS;
    let seconds = (ms / SECOND_MS) as u32;
    let fraction = ((ms % SECOND_MS) * FRACTION_UNIT / SECOND_MS) as u32;
    buf[TRANSMIT..TRANSMIT + size_of::<u32>()].copy_from_slice(&seconds.to_be_bytes());
    buf[TRANSMIT + size_of::<u32>()..].copy_from_slice(&fraction.to_be_bytes());
    buf
}

struct Packet([u8; HEADER]);
impl Packet {
    fn word(&self, offset: usize) -> i64 {
        u32::from_be_bytes(*self.0[offset..].first_chunk().unwrap()).into()
    }
    fn timestamp(&self, offset: usize) -> Option<i64> {
        let secs = self.word(offset);
        let frac = self.word(offset + size_of::<u32>());
        (secs != 0 || frac != 0).then(|| {
            secs * SECOND_MS - NTP_EPOCH_MS + (frac * SECOND_MS + FRACTION_UNIT / 2) / FRACTION_UNIT
        })
    }
    fn short_ms(&self, offset: usize) -> i64 {
        (self.word(offset) * SECOND_MS + SHORT_UNIT / 2) / SHORT_UNIT
    }
    fn print(&self, index: u64, sent: i64, received: i64) {
        let time = |t: Option<i64>| {
            t.and_then(DateTime::from_timestamp_millis)
                .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
                .unwrap_or_else(|| "-".into())
        };
        let t2 = self.timestamp(RECEIVE);
        let t3 = self.timestamp(TRANSMIT);
        let (offset, delay) = match (t2, t3) {
            (Some(a), Some(b)) => (
                format!("{:.3}", ((a - sent) + (b - received)) as f64 / 2.0),
                format!("{:.3}", (received - sent - (b - a)) as f64),
            ),
            _ => ("-".to_string(), "-".to_string()),
        };
        let first = self.0[FLAGS];
        let mode = first & MODE_MASK;
        let version = (first >> VERSION_SHIFT) & MODE_MASK;
        let id = &self.0[REFERENCE_ID..REFERENCE];
        let ascii: String = id
            .iter()
            .map(|b| match b & 0x7f {
                c @ b' '..=b'~' => char::from(c),
                _ => '.',
            })
            .collect();
        println!("\n[请求 {index}] 响应成功");
        println!(
            "  服务端模式:     {} (mode={mode})",
            MODE_NAMES[usize::from(mode)]
        );
        println!("  版本/层级:      v{version} / stratum {}", self.0[STRATUM]);
        println!(
            "  Poll/Precision: {} / {}",
            self.0[POLL], self.0[PRECISION] as i8
        );
        println!("  Reference ID:   {ascii} (0x{})", hex::encode(id));
        println!("  Root Delay:     {} ms", self.short_ms(ROOT_DELAY));
        println!("  Root Dispersion:{} ms", self.short_ms(ROOT_DISPERSION));
        println!("  Reference Time: {}", time(self.timestamp(REFERENCE)));
        println!("  Originate Time: {}", time(self.timestamp(ORIGINATE)));
        println!("  Receive Time:   {}", time(t2));
        println!("  Transmit Time:  {}", time(t3));
        println!("  Client Recv:    {}", time(Some(received)));
        println!("  Clock Offset:   {offset} ms");
        println!("  Round Trip:     {delay} ms");
    }
}

fn measure(index: u64, host: &str, port: u16, v6: bool, timeout: u64, version: u8) -> Result<()> {
    let server = (host, port)
        .to_socket_addrs()?
        .find(|x| x.is_ipv6() == v6)
        .context("找不到服务器地址")?;
    let socket = UdpSocket::bind(if v6 { "[::]:0" } else { "0.0.0.0:0" })?;
    socket.set_read_timeout(Some(Duration::from_millis(timeout)))?;
    let sent = Utc::now().timestamp_millis();
    socket.send_to(&request(sent, version), server)?;
    let mut data = [0; u16::MAX as usize];
    let n = match socket.recv(&mut data) {
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            anyhow::bail!("等待响应超时 ({timeout} ms)")
        }
        result => result?,
    };
    let received = Utc::now().timestamp_millis();
    ensure!(n >= HEADER, "响应长度不足 {HEADER} 字节: {n}");
    Packet(*data.first_chunk().unwrap()).print(index, sent, received);
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    let v6 = flag(args, "--v6");
    let host = option(args, "--server", if v6 { "::1" } else { "127.0.0.1" });
    let v6 = v6 || host.parse::<Ipv6Addr>().is_ok();
    let port = port(args, DEFAULT_PORT)?;
    ensure!(port != 0, "--port 端口非法: 0");
    let number = |name: &str, default: &str| -> Result<u64> {
        let raw = option(args, name, default);
        Ok(raw
            .parse::<NonZeroU64>()
            .with_context(|| format!("{name} 参数非法: {raw}"))?
            .get())
    };
    let count = number("--count", "1")?;
    let timeout = number("--timeout", "3000")?;
    let version = number("--version", "4")?;
    ensure!(
        (1..=4).contains(&version),
        "--version 仅支持 1-4，当前值: {version}"
    );
    ensure!(
        !v6 || host.parse::<Ipv4Addr>().is_err(),
        "--v6 模式下 --server 必须是 IPv6 地址，当前值: {host}"
    );
    println!("{RULE}\n  NTP 客户端测试\n{RULE}");
    println!("  服务器地址: {host}:{port}");
    println!("  Socket类型: UDP{}", if v6 { 6 } else { 4 });
    println!("  请求次数:   {count}\n  超时时间:   {timeout} ms\n  NTP版本:    v{version}\n{RULE}");
    let mut failed = 0;
    for i in 1..=count {
        if let Err(e) = measure(i, host, port, v6, timeout, version as u8) {
            failed += 1;
            println!("\n[请求 {i}] 失败: {e}");
        }
    }
    println!(
        "\n{RULE}\n  总计: {} 成功, {failed} 失败\n{RULE}",
        count - failed
    );
    ensure!(failed == 0, "");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn client_request_and_epoch() {
        let data = request(500, 4);
        assert_eq!(&data[..4], &[0x23, 0, 4, 236]);
        assert_eq!(&data[TRANSMIT..], &[0x83, 0xaa, 0x7e, 0x80, 0x80, 0, 0, 0]);
        assert_eq!(Packet(data).timestamp(TRANSMIT), Some(500));
        assert_eq!(Packet(data).timestamp(ORIGINATE), None);
    }
}
