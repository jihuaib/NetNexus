//! DHCP probes share one ephemeral source port, just like the interactive script.
//! A transaction ID routes each reply and each client has its own step timeout.
use crate::transfer_utils::{flag, option};
use anyhow::{anyhow, ensure, Context, Result};
use netnexus_wire::{network::ethernet::MAC_LEN, number, take, word};
use std::{
    collections::{HashMap, VecDeque},
    io::ErrorKind,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket},
    time::{Duration, Instant},
};

const RULE: &str = "============================================================";
const ETHERNET: u8 = 1;
const LOCAL_UNICAST: u8 = 0x02;
type Mac = [u8; MAC_LEN];

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|e| anyhow!("{e}"))?;
    Ok(bytes)
}
fn mac(text: &str) -> Result<Mac> {
    text.split([':', '-'])
        .map(|s| u8::from_str_radix(s, 16))
        .collect::<Result<Vec<_>, _>>()
        .ok()
        .and_then(|v| v.try_into().ok())
        .with_context(|| format!("无效MAC地址: {text}"))
}
fn display(mac: Mac) -> String {
    mac.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

mod v4 {
    use super::*;
    use std::ops::Range;
    pub const SERVER_PORT: u16 = 67;
    const BOOTREQUEST: u8 = 1;
    const BOOTREPLY: u8 = 2;
    const BROADCAST: u16 = 0x8000;
    const XID: Range<usize> = 4..8;
    const FLAGS: Range<usize> = 10..12;
    const CIADDR: Range<usize> = 12..16;
    const YIADDR: Range<usize> = 16..20;
    const CHADDR: Range<usize> = 28..28 + MAC_LEN;
    const COOKIE: Range<usize> = 236..240;
    const MAGIC: [u8; 4] = [99, 130, 83, 99];
    const DISCOVER: u8 = 1;
    const OFFER: u8 = 2;
    const REQUEST: u8 = 3;
    const ACK: u8 = 5;
    const NAK: u8 = 6;
    const RELEASE: u8 = 7;
    const SUBNET_MASK: u8 = 1;
    const ROUTER: u8 = 3;
    const DNS: u8 = 6;
    const ADDRESS: u8 = 50;
    const LEASE: u8 = 51;
    const TYPE: u8 = 53;
    const SERVER_ID: u8 = 54;
    const PARAMETERS: u8 = 55;
    const PAD: u8 = 0;
    const END: u8 = 255;
    const REQUESTED: [u8; 5] = [SUBNET_MASK, ROUTER, DNS, LEASE, SERVER_ID];
    const IP_LEN: usize = size_of::<u32>();

    fn packet(kind: u8, xid: u32, mac: Mac, lease: Option<(Ipv4Addr, Ipv4Addr)>) -> Vec<u8> {
        let mut p = vec![0; COOKIE.end];
        p[..3].copy_from_slice(&[BOOTREQUEST, ETHERNET, MAC_LEN as u8]);
        p[XID].copy_from_slice(&xid.to_be_bytes());
        p[CHADDR].copy_from_slice(&mac);
        p[COOKIE].copy_from_slice(&MAGIC);
        p.extend([TYPE, 1, kind]);
        if let Some((ip, server)) = lease {
            if kind == RELEASE {
                p[CIADDR].copy_from_slice(&ip.octets());
            } else {
                p.extend([ADDRESS, IP_LEN as u8]);
                p.extend(ip.octets());
            }
            p.extend([SERVER_ID, IP_LEN as u8]);
            p.extend(server.octets());
        }
        if kind != RELEASE {
            p[FLAGS].copy_from_slice(&BROADCAST.to_be_bytes());
            p.extend([PARAMETERS, REQUESTED.len() as u8]);
            p.extend(REQUESTED);
        }
        p.push(END);
        p
    }
    pub fn discover(id: u32, mac: Mac) -> Vec<u8> {
        packet(DISCOVER, id, mac, None)
    }
    pub fn xid(p: &[u8]) -> Option<u32> {
        if p.first() != Some(&BOOTREPLY) || p.get(COOKIE)? != MAGIC {
            return None;
        }
        Some(u32::from_be_bytes(p[XID].try_into().ok()?))
    }
    pub fn receive(client: &mut Client, p: &[u8], options: &Options) -> Result<Action> {
        let mut input = &p[COOKIE.end..];
        let mut values = HashMap::new();
        while !input.is_empty() {
            let [kind] = number(&mut input)?;
            if kind == END {
                break;
            }
            if kind == PAD {
                continue;
            }
            let [n] = number(&mut input)?;
            values.insert(kind, take(&mut input, usize::from(n))?);
        }
        let bytes = |k| values.get(&k)?.first_chunk::<IP_LEN>().copied();
        let ip = |k| bytes(k).map(Ipv4Addr::from);
        let lease = bytes(LEASE).map(u32::from_be_bytes);
        let assigned = Ipv4Addr::from(<[u8; IP_LEN]>::try_from(&p[YIADDR])?);
        let server = ip(SERVER_ID);
        let tag = &client.tag;
        match (
            client.wait,
            values.get(&TYPE).and_then(|v| v.first()).copied(),
        ) {
            ("OFFER", Some(OFFER)) => {
                let value = |kind| {
                    ip(kind)
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| "-".into())
                };
                let dns = values
                    .get(&DNS)
                    .map(|v| {
                        v.as_chunks::<IP_LEN>()
                            .0
                            .iter()
                            .map(|b| Ipv4Addr::from(*b).to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "-".into());
                println!("{tag} [2/4] 收到 OFFER\n       提供IP:   {assigned}");
                println!("       服务器:   {}\n       子网掩码: {}\n       网关:     {}\n       DNS:      {dns}",value(SERVER_ID),value(SUBNET_MASK),value(ROUTER));
                println!(
                    "       租约时间: {}",
                    lease.map_or_else(|| "-".into(), |n| format!("{n} 秒"))
                );
                let server = server.context("OFFER 中无 ServerID")?;
                client.wait = "ACK";
                println!("{tag} [3/4] 发送 REQUEST -> {assigned}");
                Ok(Action::Send(packet(
                    REQUEST,
                    client.id,
                    client.mac,
                    Some((assigned, server)),
                )))
            }
            ("ACK", Some(ACK)) => {
                println!("{tag} [4/4] 收到 ACK -> 租约成功！IP = {assigned}");
                let release = if options.release {
                    Some(packet(
                        RELEASE,
                        client.id,
                        client.mac,
                        Some((assigned, server.context("ACK 中无 ServerID")?)),
                    ))
                } else {
                    None
                };
                let lease = lease.map_or_else(|| "undefined".into(), |s| s.to_string());
                Ok(Action::Done {
                    ip: assigned.to_string(),
                    summary: format!("MAC={}  IP={assigned}  租约={lease}s", display(client.mac)),
                    release,
                })
            }
            ("ACK", Some(NAK)) => anyhow::bail!("服务器返回NAK，拒绝分配"),
            _ => Ok(Action::Ignore),
        }
    }
}

mod v6 {
    use super::*;
    pub const SERVER_PORT: u16 = 547;
    const SOLICIT: u8 = 1;
    const ADVERTISE: u8 = 2;
    const REQUEST: u8 = 3;
    const REPLY: u8 = 7;
    const RELEASE: u8 = 8;
    const CLIENT_ID: u16 = 1;
    const SERVER_ID: u16 = 2;
    const IA_NA: u16 = 3;
    const IA_ADDR: u16 = 5;
    const ORO: u16 = 6;
    const ELAPSED: u16 = 8;
    const DNS: u16 = 23;
    const DUID_LL: u16 = 3;
    const TXID_LEN: usize = 3;
    pub const TXID_COUNT: u64 = 1 << (TXID_LEN * u8::BITS as usize);
    const HEADER: usize = 1 + TXID_LEN;
    const TIMERS: usize = 2 * size_of::<u32>();
    const IA_HEADER: usize = size_of::<u32>() + TIMERS;
    const IP_LEN: usize = size_of::<u128>();
    #[derive(Clone, Copy)]
    pub struct Lease {
        addr: Ipv6Addr,
        preferred: u32,
        valid: u32,
    }
    fn ip(addr: Ipv6Addr) -> String {
        addr.segments()
            .iter()
            .map(|x| format!("{x:x}"))
            .collect::<Vec<_>>()
            .join(":")
    }
    fn duid(mac: Mac) -> Vec<u8> {
        let mut data = DUID_LL.to_be_bytes().to_vec();
        data.extend(u16::from(ETHERNET).to_be_bytes());
        data.extend(mac);
        data
    }
    fn push(buf: &mut Vec<u8>, k: u16, bytes: &[u8]) -> Result<()> {
        buf.extend(k.to_be_bytes());
        buf.extend(u16::try_from(bytes.len())?.to_be_bytes());
        buf.extend(bytes);
        Ok(())
    }
    fn packet(kind: u8, client: &Client, lease: Option<Lease>) -> Result<Vec<u8>> {
        let mut p = client.id.to_be_bytes().to_vec();
        p[0] = kind;
        push(&mut p, CLIENT_ID, &duid(client.mac))?;
        let mut ia = client.iaid.to_vec();
        ia.extend([0; TIMERS]);
        if let Some(lease) = lease {
            push(&mut p, SERVER_ID, &client.server_id)?;
            let mut address = lease.addr.octets().to_vec();
            address.extend([0; TIMERS]);
            push(&mut ia, IA_ADDR, &address)?;
        }
        push(&mut p, IA_NA, &ia)?;
        if kind != RELEASE {
            push(&mut p, ORO, &DNS.to_be_bytes())?;
        }
        push(&mut p, ELAPSED, &0u16.to_be_bytes())?;
        Ok(p)
    }
    pub fn solicit(client: &Client) -> Result<Vec<u8>> {
        packet(SOLICIT, client, None)
    }
    pub fn xid(p: &[u8]) -> Option<u32> {
        let [_, a, b, c] = *p.first_chunk::<HEADER>()?;
        Some(u32::from_be_bytes([0, a, b, c]))
    }
    pub fn new_id() -> Result<u32> {
        let [a, b, c] = random::<TXID_LEN>()?;
        Ok(u32::from_be_bytes([0, a, b, c]))
    }
    fn field(mut input: &[u8], key: u16) -> Option<&[u8]> {
        let mut result = None;
        while input.len() >= 2 * size_of::<u16>() {
            let k = u16::from_be_bytes(number(&mut input).ok()?);
            let len = word(&mut input).ok()?;
            let count = len.min(input.len());
            let value = take(&mut input, count).ok()?;
            if k == key {
                result = Some(value);
            }
        }
        result
    }
    fn lease(opts: &[u8]) -> Option<Lease> {
        let mut data = field(field(opts, IA_NA)?.get(IA_HEADER..)?, IA_ADDR)?;
        Some(Lease {
            addr: Ipv6Addr::from(number::<IP_LEN>(&mut data).ok()?),
            preferred: u32::from_be_bytes(number(&mut data).ok()?),
            valid: u32::from_be_bytes(number(&mut data).ok()?),
        })
    }
    pub fn receive(client: &mut Client, p: &[u8], options: &Options) -> Result<Action> {
        let tag = &client.tag;
        let opts = &p[HEADER..];
        match (client.wait, p[0]) {
            ("ADVERTISE", ADVERTISE) => {
                let lease = lease(opts);
                let dns = field(opts, DNS)
                    .unwrap_or_default()
                    .as_chunks::<IP_LEN>()
                    .0
                    .iter()
                    .map(|b| ip(Ipv6Addr::from(*b)))
                    .collect::<Vec<_>>()
                    .join(", ");
                println!("{tag} [2/4] 收到 ADVERTISE");
                println!(
                    "       提供IP:         {}",
                    lease.map_or_else(|| "(无)".into(), |l| ip(l.addr))
                );
                println!(
                    "       首选生命周期:   {} 秒",
                    lease.map_or_else(|| "-".into(), |l| l.preferred.to_string())
                );
                println!(
                    "       有效生命周期:   {} 秒",
                    lease.map_or_else(|| "-".into(), |l| l.valid.to_string())
                );
                println!(
                    "       DNS:            {}",
                    if dns.is_empty() { "-" } else { &dns }
                );
                let (Some(lease), Some(id)) = (lease, field(opts, SERVER_ID)) else {
                    anyhow::bail!("ADVERTISE 中无可用地址或 ServerID")
                };
                client.server_id = id.to_vec();
                client.offer = Some(lease);
                client.wait = "REPLY";
                println!("{tag} [3/4] 发送 REQUEST -> {}", ip(lease.addr));
                Ok(Action::Send(packet(REQUEST, client, Some(lease))?))
            }
            ("REPLY", REPLY) => {
                let assigned = lease(opts).or(client.offer).context("REPLY 中无可用地址")?;
                let address = ip(assigned.addr);
                println!("{tag} [4/4] 收到 REPLY -> 租约成功！IP = {address}");
                let release = options
                    .release
                    .then(|| packet(RELEASE, client, Some(assigned)))
                    .transpose()?;
                Ok(Action::Done {
                    ip: address.clone(),
                    release,
                    summary: format!(
                        "IP={address}  有效生命周期={}s\n         DUID={}",
                        assigned.valid,
                        hex::encode(duid(client.mac))
                    ),
                })
            }
            _ => Ok(Action::Ignore),
        }
    }
}

struct Options {
    server: SocketAddr,
    host: String,
    timeout: Duration,
    release: bool,
}
enum Action {
    Ignore,
    Send(Vec<u8>),
    Done {
        ip: String,
        release: Option<Vec<u8>>,
        summary: String,
    },
}
struct Client {
    id: u32,
    mac: Mac,
    iaid: [u8; 4],
    tag: String,
    server_id: Vec<u8>,
    offer: Option<v6::Lease>,
    wait: &'static str,
    result: Option<Result<String>>,
}

fn drive(socket: &UdpSocket, clients: &mut [Client], o: &Options) -> Result<()> {
    let v6 = o.server.is_ipv6();
    let mut active = HashMap::new();
    // All transactions use the same duration. Their deadlines are naturally
    // ordered, so a reply need not rescan every client for expired timers.
    let mut deadlines = VecDeque::new();
    for (i, c) in clients.iter_mut().enumerate() {
        while active.contains_key(&c.id) {
            c.id = if v6 {
                v6::new_id()?
            } else {
                u32::from_be_bytes(random()?)
            };
        }
        let label = if v6 { "SOLICIT" } else { "DISCOVER" };
        let packet = if v6 {
            v6::solicit(c)?
        } else {
            v4::discover(c.id, c.mac)
        };
        println!(
            "{} [1/4] 发送 {label} -> {}:{}",
            c.tag,
            o.host,
            o.server.port()
        );
        if let Err(e) = socket.send_to(&packet, o.server) {
            c.result = Some(Err(if v6 {
                anyhow!("发送 {label} 失败: {e}")
            } else {
                anyhow!("发送{label}失败: {e}")
            }));
            continue;
        }
        deadlines.push_back((Instant::now() + o.timeout, i, c.wait));
        active.insert(c.id, i);
    }
    let mut buf = [0; u16::MAX as usize];
    while let Some(&(deadline, index, wait)) = deadlines.front() {
        let now = Instant::now();
        let c = &mut clients[index];
        if c.wait != wait || c.result.is_some() {
            deadlines.pop_front();
            continue;
        }
        if deadline <= now {
            c.result = Some(Err(anyhow!(
                "等待 {wait} 超时 ({}ms)",
                o.timeout.as_millis()
            )));
            active.remove(&c.id);
            deadlines.pop_front();
            continue;
        }
        socket.set_read_timeout(Some(deadline - now))?;
        let n = match socket.recv(&mut buf) {
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
            result => result?,
        };
        let p = &buf[..n];
        let xid = if v6 { v6::xid(p) } else { v4::xid(p) };
        let Some(&i) = xid.and_then(|id| active.get(&id)) else {
            continue;
        };
        let c = &mut clients[i];
        let result = if v6 {
            v6::receive(c, p, o)
        } else {
            v4::receive(c, p, o)
        };
        c.result = Some(match result {
            Ok(Action::Ignore) => continue,
            Ok(Action::Send(request)) => match socket.send_to(&request, o.server) {
                Ok(_) => {
                    deadlines.push_back((Instant::now() + o.timeout, i, c.wait));
                    continue;
                }
                Err(e) => Err(if v6 {
                    anyhow!("发送 REQUEST 失败: {e}")
                } else {
                    anyhow!("发送REQUEST失败: {e}")
                }),
            },
            Ok(Action::Done {
                ip,
                release,
                summary,
            }) => {
                if let Some(p) = release {
                    match socket.send_to(&p, o.server) {
                        Ok(_) => println!("{} [+]   发送 RELEASE（{ip} 已归还）", c.tag),
                        Err(e) => eprintln!(
                            "{} RELEASE{}发送失败: {e}",
                            c.tag,
                            if v6 { " " } else { "" }
                        ),
                    }
                }
                Ok(summary)
            }
            Err(e) => Err(e),
        });
        active.remove(&c.id);
    }
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    let v6 = flag(args, "--v6");
    let release = flag(args, "--release");
    let version = if v6 { "DHCPv6" } else { "DHCPv4" };
    let port = |key: &str, default: u16| -> Result<u16> {
        let default = default.to_string();
        let s = option(args, key, &default);
        s.parse::<std::num::NonZeroU16>()
            .map(|v| v.get())
            .with_context(|| format!("{key} 端口非法: {s}"))
    };
    let port4 = port("--port", v4::SERVER_PORT)?;
    let port6 = port(
        "--port6",
        if port4 == v4::SERVER_PORT {
            v6::SERVER_PORT
        } else {
            port4
        },
    )?;
    let (host, port) = if v6 {
        (option(args, "--server6", "::1"), port6)
    } else {
        (option(args, "--server", "255.255.255.255"), port4)
    };
    let count = option(args, "--count", "1").parse::<usize>()?;
    let capacity = if v6 {
        v6::TXID_COUNT
    } else {
        1u64 << u32::BITS
    };
    ensure!(
        count as u64 <= capacity,
        "{version} 客户端数量超过可用事务 ID 数量 {capacity}"
    );
    let ms = option(args, "--timeout", "5000").parse::<u64>()?;
    let timeout = Duration::from_millis(ms);
    ensure!(
        Instant::now().checked_add(timeout).is_some(),
        "超时时间非法"
    );
    println!("{RULE}\n  {version} 客户端测试\n{RULE}");
    println!("  服务器地址: {host}:{port}\n  客户端数量: {count}\n  租约后释放: {}\n  超时时间:   {ms} ms\n{RULE}\n",if release{"是"}else{"否"});
    let custom = option(args, "--mac", "");
    let mut clients = Vec::new();
    for i in 1..=count {
        let mac = if count == 1 && !custom.is_empty() {
            mac(custom).map_err(|e| anyhow!("\n[错误] {e}"))?
        } else {
            let mut bytes = random::<MAC_LEN>()?;
            bytes[0] = LOCAL_UNICAST;
            bytes
        };
        clients.push(Client {
            id: if v6 {
                v6::new_id()?
            } else {
                u32::from_be_bytes(random()?)
            },
            mac,
            iaid: random()?,
            tag: format!("[客户端{i}][{version}][{}]", display(mac)),
            offer: None,
            server_id: Vec::new(),
            wait: if v6 { "ADVERTISE" } else { "OFFER" },
            result: None,
        });
    }
    let server = (host, port)
        .to_socket_addrs()?
        .find(|x| x.is_ipv6() == v6)
        .context("找不到服务器地址")?;
    let socket = UdpSocket::bind(if v6 { "[::]:0" } else { "0.0.0.0:0" })?;
    if !v6 {
        socket.set_broadcast(true)?;
    }
    println!(
        "套接字就绪，监听端口 {}（服务器响应将发回此端口）\n",
        socket.local_addr()?.port()
    );
    drive(
        &socket,
        &mut clients,
        &Options {
            server,
            host: host.into(),
            timeout,
            release,
        },
    )?;
    println!("\n{RULE}\n  测试结果\n{RULE}");
    let mut failed = 0;
    for (i, client) in clients.into_iter().enumerate() {
        match client.result.context("客户端未完成")? {
            Ok(summary) => println!("  [成功] 客户端{}: {summary}", i + 1),
            Err(e) => {
                failed += 1;
                println!("  [失败] 客户端{}: {} {e}", i + 1, client.tag);
            }
        }
    }
    println!(
        "{RULE}\n  总计: {} 成功, {failed} 失败\n{RULE}",
        count - failed
    );
    ensure!(failed == 0, "");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discover_and_transaction_id() -> Result<()> {
        let address = mac("02-AA-bb-cc-dd-ee")?;
        assert_eq!(display(address), "02:aa:bb:cc:dd:ee");
        let mut packet = v4::discover(0x11223344, address);
        assert_eq!(
            &packet[..12],
            &[1, 1, 6, 0, 0x11, 0x22, 0x33, 0x44, 0, 0, 0x80, 0]
        );
        assert_eq!(
            &packet[236..],
            &[99, 130, 83, 99, 53, 1, 1, 55, 5, 1, 3, 6, 51, 54, 255]
        );
        assert!(v4::xid(&packet).is_none());
        packet[0] = 2;
        assert_eq!(v4::xid(&packet), Some(0x11223344));
        assert!(v4::xid(&packet[..239]).is_none());
        assert_eq!(v6::xid(&[2, 1, 2, 3]), Some(0x010203));
        assert!(v6::xid(&[2, 1, 2]).is_none());
        Ok(())
    }
}
