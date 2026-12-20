//! Linux UAPI from include/uapi/linux/tcp.h. Use the fixed layouts directly
//! so building the service doesn't depend on new distro header packages.
pub mod rotation;
use crate::config::{Ao, Authentication, Profile};
use anyhow::{ensure, Context, Result};
use socket2::{Domain, Protocol, Socket};
use std::{
    io,
    mem::{offset_of, size_of},
    net::IpAddr,
    os::fd::AsRawFd,
};
use tokio::net::TcpStream;
use zeroize::Zeroize;

// Fixed Linux UAPI layouts. Validate independently of the Rust representation.
const SOCKADDR_BYTES: usize = 128;
const ALGORITHM_NAME_BYTES: usize = 64;
const AO_COUNTERS: usize = 5;
const MD5_STRUCT_BYTES: usize = 216;
const MD5_KEY_OFFSET: usize = 136;
const ADD_STRUCT_BYTES: usize = 288;
const ADD_PREFIX_OFFSET: usize = 202;
const ADD_KEY_OFFSET: usize = 208;
const INFO_STRUCT_BYTES: usize = 48;
const INFO_CURRENT_OFFSET: usize = 6;

const TCP_MD5SIG_EXT: libc::c_int = 32;
const TCP_MD5SIG_FLAG_PREFIX: u8 = 1;
const TCP_AO_ADD_KEY: libc::c_int = 38;
const TCP_AO_INFO: libc::c_int = 40;

// C unsigned bitfields in the TCP_AO_INFO flag word.
const fn flag(bit: u32) -> u32 {
    if cfg!(target_endian = "little") {
        1 << bit
    } else {
        1 << (u32::BITS - 1 - bit)
    }
}
const CURRENT: u32 = flag(0);
const RNEXT: u32 = flag(1);
const REQUIRED: u32 = flag(2);

#[repr(C, align(8))]
struct Md5 {
    addr: [u8; SOCKADDR_BYTES],
    flags: u8,
    prefix: u8,
    keylen: u16,
    ifindex: i32,
    key: [u8; crate::MAX_KEY_BYTES],
}
#[repr(C, align(8))]
struct Add {
    addr: [u8; SOCKADDR_BYTES],
    algorithm: [u8; ALGORITHM_NAME_BYTES],
    ifindex: i32,
    flags: u32,
    reserved: u16,
    prefix: u8,
    send_id: u8,
    receive_id: u8,
    maclen: u8,
    keyflags: u8,
    keylen: u8,
    key: [u8; crate::MAX_KEY_BYTES],
}
#[derive(Default)]
#[repr(C, align(8))]
struct Info {
    flags: u32,
    reserved: u16,
    current: u8,
    rnext: u8,
    counters: [u64; AO_COUNTERS],
}

const _: () = {
    assert!(size_of::<Md5>() == MD5_STRUCT_BYTES && offset_of!(Md5, key) == MD5_KEY_OFFSET);
    assert!(
        size_of::<Add>() == ADD_STRUCT_BYTES
            && offset_of!(Add, prefix) == ADD_PREFIX_OFFSET
            && offset_of!(Add, key) == ADD_KEY_OFFSET
    );
    assert!(
        size_of::<Info>() == INFO_STRUCT_BYTES && offset_of!(Info, current) == INFO_CURRENT_OFFSET
    );
    assert!(size_of::<libc::sockaddr_storage>() == SOCKADDR_BYTES);
};

fn address(addr: IpAddr) -> [u8; SOCKADDR_BYTES] {
    let mut out = [0; SOCKADDR_BYTES];
    let family = match addr {
        IpAddr::V4(ip) => {
            let i = offset_of!(libc::sockaddr_in, sin_addr);
            out[i..i + ip.octets().len()].copy_from_slice(&ip.octets());
            libc::AF_INET
        }
        IpAddr::V6(ip) => {
            let i = offset_of!(libc::sockaddr_in6, sin6_addr);
            out[i..i + ip.octets().len()].copy_from_slice(&ip.octets());
            libc::AF_INET6
        }
    };
    out[..size_of::<libc::sa_family_t>()]
        .copy_from_slice(&(family as libc::sa_family_t).to_ne_bytes());
    out
}

fn set<T>(socket: &impl AsRawFd, option: libc::c_int, command: &T) -> io::Result<()> {
    // SAFETY: all callers use the padding-free C layouts above. The kernel
    // reads exactly the passed object while the socket and command are live.
    let result = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::IPPROTO_TCP,
            option,
            std::ptr::from_ref(command).cast(),
            size_of::<T>() as libc::socklen_t,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn info(socket: &impl AsRawFd) -> Result<Info> {
    let mut result = Info::default();
    let mut len = size_of::<Info>() as libc::socklen_t;
    // SAFETY: Info is writable, initialized, and accepts all bit patterns.
    // len limits the syscall to the lifetime and size of result.
    let rc = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::IPPROTO_TCP,
            TCP_AO_INFO,
            std::ptr::from_mut(&mut result).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error()).context("读取 TCP_AO_INFO 失败");
    }
    ensure!(
        len as usize == size_of::<Info>() && result.flags & REQUIRED != 0,
        "未确认 Linux 内核已强制开启 TCP-AO"
    );
    Ok(result)
}

fn add_ao(socket: &impl AsRawFd, profile: &Profile<'_>, secret: &[u8], ao: &Ao) -> Result<()> {
    let mut cmd = Add {
        addr: address(profile.network),
        algorithm: [0; ALGORITHM_NAME_BYTES],
        ifindex: 0,
        flags: 0,
        reserved: 0,
        prefix: profile.prefix,
        send_id: ao.send_id,
        receive_id: ao.receive_id,
        maclen: ao.mac_length,
        keyflags: 0,
        keylen: secret.len() as u8,
        key: [0; crate::MAX_KEY_BYTES],
    };
    cmd.algorithm[..ao.algorithm.len()].copy_from_slice(ao.algorithm.as_bytes());
    cmd.key[..secret.len()].copy_from_slice(secret);
    let rc = set(socket, TCP_AO_ADD_KEY, &cmd);
    cmd.key.zeroize();
    rc.context("安装 TCP-AO 密钥失败，请检查 Linux 内核及算法支持")
}
fn add_md5(socket: &Socket, profile: &Profile<'_>, secret: &[u8]) -> Result<()> {
    let mut cmd = Md5 {
        addr: address(profile.network),
        flags: TCP_MD5SIG_FLAG_PREFIX,
        prefix: profile.prefix,
        keylen: secret.len() as u16,
        ifindex: 0,
        key: [0; crate::MAX_KEY_BYTES],
    };
    cmd.key[..secret.len()].copy_from_slice(secret);
    let rc = set(socket, TCP_MD5SIG_EXT, &cmd);
    cmd.key.zeroize();
    rc.context("安装 TCP MD5 密钥失败，请检查 Linux 内核 TCP_MD5SIG_EXT 支持")
}

pub(super) fn configure(socket: &Socket, ipv6: bool, profiles: &[Profile<'_>]) -> Result<()> {
    let family = if ipv6 { Domain::IPV6 } else { Domain::IPV4 };
    ensure!(
        socket.domain()? == family && socket.protocol()? == Some(Protocol::TCP),
        "认证套接字类型或地址族不匹配"
    );
    ensure!(
        !ipv6 || socket.only_v6()?,
        "TCP 认证要求 IPv4 和 IPv6 使用独立监听套接字"
    );
    let mut require_ao = false;
    for profile in profiles.iter().filter(|p| p.network.is_ipv6() == ipv6) {
        match &profile.auth {
            Authentication::StaticAo(secret, ao) => {
                add_ao(socket, profile, secret, ao)?;
                require_ao = true;
            }
            Authentication::Md5(secret) => add_md5(socket, profile, secret)?,
            Authentication::Scheduled => anyhow::bail!("当前 TCP-AO 不支持定时轮换"),
        }
    }
    if require_ao {
        require_authentication(socket)?;
    }
    Ok(())
}

fn require_authentication(socket: &Socket) -> Result<()> {
    let command = Info {
        flags: REQUIRED,
        ..Info::default()
    };
    set(socket, TCP_AO_INFO, &command).context("强制 TCP-AO 认证失败")?;
    info(socket)?;
    Ok(())
}

pub(super) fn accept(stream: &TcpStream, profile: &Profile<'_>) -> Result<()> {
    if let Authentication::StaticAo(_, ao) = &profile.auth {
        // The child must already be authenticated before any socket setting
        // can change. A single static key must be current in both directions.
        let inherited = info(stream)?;
        let active = CURRENT | RNEXT;
        ensure!(
            inherited.flags & active == active
                && inherited.current == ao.send_id
                && inherited.rnext == ao.receive_id,
            "TCP-AO 已接收连接的密钥标识与认证 Profile 不符"
        );
    }
    Ok(())
}
