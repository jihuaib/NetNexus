//! Live Linux TCP-AO key rings. A single owner serializes accept, schedule
//! boundaries and profile edits. No change can make authentication optional.
use super::{
    add_ao, address, flag, info, require_authentication, set, Ao, Info, Profile,
    ALGORITHM_NAME_BYTES, CURRENT, REQUIRED, RNEXT, SOCKADDR_BYTES, TCP_AO_INFO,
};
use crate::{config, MAX_KEYS_PER_PROFILE, MAX_KEY_BYTES};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    mem::{offset_of, size_of},
    net::{IpAddr, Shutdown},
    ops::Range,
    os::fd::AsRawFd,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::net::{TcpListener, TcpStream};
use zeroize::{Zeroize, Zeroizing};

const TCP_AO_DEL_KEY: libc::c_int = 39;
const TCP_AO_GET_KEYS: libc::c_int = 41;
const GET_ALL: u16 = if cfg!(target_endian = "little") {
    1 << 2
} else {
    1 << 13
};
const DELETE_ASYNC: u32 = flag(2);
const DELETE_BYTES: usize = 144;
const DUMP_BYTES: usize = 304;
const DUMP_COUNT_OFFSET: usize = 272;
const EXPIRED: &str = "TCP_AO_KEYS_EXPIRED";
const CLOCK_ROLLBACK: &str = "TCP_AO_CLOCK_ROLLBACK";
const CLOCK_UNAVAILABLE: &str = "TCP_AO_CLOCK_UNAVAILABLE";
const ROTATION_FAILED: &str = "TCP_AO_ROTATION_FAILED";
const RELOAD_FAILED: &str = "TCP_AO_RELOAD_FAILED";

#[repr(C, align(8))]
struct Delete {
    addr: [u8; SOCKADDR_BYTES],
    ifindex: i32,
    flags: u32,
    reserved: u16,
    prefix: u8,
    send_id: u8,
    receive_id: u8,
    current: u8,
    rnext: u8,
    keyflags: u8,
}

#[repr(C, align(8))]
struct Dump {
    addr: [u8; SOCKADDR_BYTES],
    algorithm: [u8; ALGORITHM_NAME_BYTES],
    key: [u8; MAX_KEY_BYTES],
    count: u32,
    flags: u16,
    send_id: u8,
    receive_id: u8,
    prefix: u8,
    maclen: u8,
    keyflags: u8,
    keylen: u8,
    ifindex: i32,
    good: u64,
    bad: u64,
}

const _: () = {
    assert!(size_of::<Delete>() == DELETE_BYTES);
    assert!(size_of::<Dump>() == DUMP_BYTES && offset_of!(Dump, count) == DUMP_COUNT_OFFSET);
};

impl Drop for Dump {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

struct Key {
    ao: Ao,
    secret: Zeroizing<Vec<u8>>,
    accept: Range<u64>,
    send: Range<u64>,
}

impl Key {
    fn same(&self, other: &Self) -> bool {
        self.ao == other.ao && self.secret == other.secret
    }

    fn conflicts(&self, other: &Self) -> bool {
        self.ao.send_id == other.ao.send_id || self.ao.receive_id == other.ao.receive_id
    }

    fn matches(&self, dump: &Dump) -> bool {
        let algorithm = dump.algorithm.split(|&b| b == 0).next().unwrap_or_default();
        self.ao.send_id == dump.send_id
            && self.ao.receive_id == dump.receive_id
            && self.ao.mac_length == dump.maclen
            && dump.ifindex == 0
            && dump.keyflags == 0
            && (algorithm == self.ao.algorithm.as_bytes()
                || (self.ao.algorithm == "cmac(aes128)" && algorithm == b"cmac(aes)"))
            && dump.key.get(..usize::from(dump.keylen)) == Some(self.secret.as_slice())
    }

    fn select(&self, socket: &impl AsRawFd) -> Result<()> {
        let command = Info {
            flags: CURRENT | RNEXT | REQUIRED,
            current: self.ao.send_id,
            rnext: self.ao.receive_id,
            ..Info::default()
        };
        set(socket, TCP_AO_INFO, &command)?;
        let actual = info(socket)?;
        ensure!(
            actual.flags & command.flags == command.flags
                && actual.current == command.current
                && actual.rnext == command.rnext,
            "TCP-AO 密钥切换失败"
        );
        Ok(())
    }
}

struct Plan {
    peer: Profile<'static>,
    metadata: Value,
    keys: Vec<Key>,
}

impl Plan {
    fn new(auth: &Value, now: u64) -> Result<Self> {
        ensure!(auth["authType"] == "tcp-ao", "缺少 TCP-AO 配置");
        let profiles = config::profiles(auth)?.context("缺少 TCP-AO Profile")?;
        ensure!(profiles.len() == 1, "请选择一个 TCP-AO Profile");
        let profile = &auth["profiles"][0];
        config::validate_windows(profile, now)?;
        let mut keys = Vec::new();
        for key in profile["keys"].as_array().context("缺少密钥")? {
            let secret = config::secret(key)?;
            keys.push(Key {
                ao: config::ao(key, secret)?,
                secret: Zeroizing::new(secret.to_vec()),
                accept: config::timestamp(&key["acceptStart"], 0)?
                    ..config::timestamp(&key["acceptEnd"], u64::MAX)?,
                send: config::timestamp(&key["sendStart"], 0)?
                    ..config::timestamp(&key["sendEnd"], u64::MAX)?,
            });
        }
        Ok(Self {
            peer: Profile {
                network: profiles[0].network,
                prefix: profiles[0].prefix,
                auth: config::Authentication::Scheduled,
            },
            metadata: json!({"id":profile["id"],"peer":profile["peer"],"name":profile["name"]}),
            keys,
        })
    }

    fn active(&self, now: u64) -> Vec<&Key> {
        self.keys
            .iter()
            .filter(|k| k.accept.contains(&now))
            .collect()
    }

    fn install(&self, socket: &impl AsRawFd, key: &Key) -> Result<()> {
        add_ao(socket, &self.peer, &key.secret, &key.ao)
    }

    fn remove(&self, socket: &impl AsRawFd, key: &Key, asynchronous: bool) -> Result<()> {
        let command = Delete {
            addr: address(self.peer.network),
            ifindex: 0,
            flags: if asynchronous { DELETE_ASYNC } else { 0 },
            reserved: 0,
            prefix: self.peer.prefix,
            send_id: key.ao.send_id,
            receive_id: key.ao.receive_id,
            current: 0,
            rnext: 0,
            keyflags: 0,
        };
        set(socket, TCP_AO_DEL_KEY, &command)?;
        Ok(())
    }

    fn configure(&self, socket: &Socket, now: u64) -> Result<()> {
        for key in self.active(now) {
            self.install(socket, key)?;
        }
        require_authentication(socket)
    }
}

// Check the actual inherited key material before accepting a child. It may
// have been queued while its listener received a same-ID key replacement.
fn inherited(socket: &TcpStream, active: &[&Key]) -> Result<Vec<usize>> {
    // SAFETY: Dump contains integers and arrays only, all zero is valid.
    let mut keys: [Dump; MAX_KEYS_PER_PROFILE] = unsafe { std::mem::zeroed() };
    keys[0].count = keys.len() as u32;
    keys[0].flags = GET_ALL;
    let mut len = size_of::<Dump>() as libc::socklen_t;
    // SAFETY: Linux uses the first nkeys as the capacity and len as one
    // element's stride. The array remains exclusively borrowed for the call.
    let rc = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::IPPROTO_TCP,
            TCP_AO_GET_KEYS,
            keys.as_mut_ptr().cast(),
            &mut len,
        )
    };
    let count = keys[0].count as usize;
    ensure!(
        rc == 0 && len as usize == size_of::<Dump>() && (1..=keys.len()).contains(&count),
        "无法验证 TCP-AO 连接"
    );
    keys[..count]
        .iter()
        .map(|dump| {
            active
                .iter()
                .position(|key| key.matches(dump))
                .context("TCP-AO 连接继承了过期密钥")
        })
        .collect()
}

fn clock() -> Result<u64, &'static str> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|t| t.as_secs())
        .map_err(|_| CLOCK_UNAVAILABLE)
}

/// A failed listener transaction may be recoverable. A failed rollback,
/// clock regression or exhausted schedule always stops the listener.
pub struct AoListener {
    plan: Plan,
    now: u64,
}

impl AoListener {
    pub fn new(auth: &Value) -> Result<Self> {
        let now = clock().map_err(anyhow::Error::msg)?;
        Ok(Self {
            plan: Plan::new(auth, now)?,
            now,
        })
    }

    pub fn network(&self) -> IpAddr {
        self.plan.peer.network
    }

    pub fn contains(&self, address: IpAddr) -> bool {
        self.plan.peer.contains(address)
    }

    pub fn configure(&self, socket: &Socket) -> Result<()> {
        self.plan.configure(socket, self.now)
    }

    pub fn accept(&self, socket: &TcpStream) -> Result<Value> {
        ensure!(
            self.plan.peer.contains(socket.peer_addr()?.ip()),
            "TCP-AO 对端未匹配"
        );
        info(socket)?;
        let active = self.plan.active(self.now);
        let present = inherited(socket, &active)?;
        for (index, key) in active.iter().enumerate() {
            if !present.contains(&index) {
                self.plan.install(socket, key)?;
            }
        }
        active
            .iter()
            .find(|k| k.send.contains(&self.now))
            .context(EXPIRED)?
            .select(socket)?;
        Ok(self.plan.metadata.clone())
    }

    pub fn advance<'a>(
        &mut self,
        listener: &TcpListener,
        clients: impl Iterator<Item = &'a Socket>,
    ) -> Result<(), &'static str> {
        let now = clock()?;
        if now < self.now {
            return Err(CLOCK_ROLLBACK);
        }
        if now == self.now {
            return Ok(());
        }
        if !self.plan.keys.iter().any(|k| k.send.contains(&now)) {
            return Err(EXPIRED);
        }
        let changed = self.plan.keys.iter().any(|k| {
            k.send.contains(&self.now) != k.send.contains(&now)
                || k.accept.contains(&self.now) != k.accept.contains(&now)
        });
        if changed {
            self.apply(listener, clients, &self.plan, now, false)?
                .map_err(|_| ROTATION_FAILED)?;
        }
        self.now = now;
        Ok(())
    }

    pub fn reload<'a>(
        &mut self,
        listener: &TcpListener,
        clients: impl Iterator<Item = &'a Socket>,
        auth: &Value,
    ) -> Result<Result<usize>, &'static str> {
        let candidate = (|| {
            let plan = Plan::new(auth, self.now)?;
            ensure!(
                self.network() == plan.peer.network
                    && self.plan.peer.prefix == plan.peer.prefix
                    && self.plan.metadata["id"] == plan.metadata["id"],
                "运行中不能修改 TCP-AO 对端或 Profile"
            );
            let domain = if self.network().is_ipv6() {
                Domain::IPV6
            } else {
                Domain::IPV4
            };
            let probe = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
            if self.network().is_ipv6() {
                probe.set_only_v6(true)?;
            }
            plan.configure(&probe, self.now)?;
            Ok(plan)
        })();
        let plan = match candidate {
            Ok(plan) => plan,
            Err(error) => return Ok(Err(error)),
        };
        let result = self.apply(listener, clients, &plan, self.now, true)?;
        if result.is_ok() {
            self.plan = plan;
        }
        Ok(result)
    }

    fn apply<'a>(
        &self,
        listener: &TcpListener,
        clients: impl Iterator<Item = &'a Socket>,
        plan: &Plan,
        now: u64,
        reload: bool,
    ) -> Result<Result<usize>, &'static str> {
        let old = self.plan.active(self.now);
        let new = plan.active(now);
        let send = *new.iter().find(|k| k.send.contains(&now)).ok_or(EXPIRED)?;
        let added: Vec<_> = new
            .iter()
            .copied()
            .filter(|k| !old.iter().any(|p| k.same(p)))
            .collect();
        let removed: Vec<_> = old
            .iter()
            .copied()
            .filter(|k| !new.iter().any(|p| k.same(p)))
            .collect();
        let conflict = |k: &&Key| removed.iter().any(|p| k.conflicts(p));
        let mut installed = Vec::new();
        let mut deleted = Vec::new();
        let update = (|| {
            for key in added.iter().copied().filter(|k| !conflict(k)) {
                plan.install(listener, key)?;
                installed.push(key);
            }
            for &key in &removed {
                plan.remove(listener, key, !reload)?;
                deleted.push(key);
            }
            for key in added.iter().copied().filter(conflict) {
                plan.install(listener, key)?;
                installed.push(key);
            }
            Ok(())
        })();
        if let Err(error) = update {
            if !reload {
                return Err(ROTATION_FAILED);
            }
            for key in installed {
                plan.remove(listener, key, false)
                    .map_err(|_| RELOAD_FAILED)?;
            }
            for key in deleted {
                plan.install(listener, key).map_err(|_| RELOAD_FAILED)?;
            }
            return Ok(Err(error));
        }
        let mut disconnected = 0;
        let reconcile = |socket: &Socket| -> Result<()> {
            ensure!(!added.iter().any(conflict), "同一 Key ID 的密钥已更新");
            for key in &added {
                plan.install(socket, key)?;
            }
            send.select(socket)?;
            for key in &removed {
                plan.remove(socket, key, false)?;
            }
            Ok(())
        };
        for socket in clients {
            if reconcile(socket).is_err() {
                let _ = socket.shutdown(Shutdown::Both);
                disconnected += 1;
            }
        }
        Ok(Ok(disconnected))
    }
}
