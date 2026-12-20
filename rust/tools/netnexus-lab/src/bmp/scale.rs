//! A streaming source. Only one batch is retained until the socket accepts it.
use super::frames::{self, Family, Report, GLOBAL, VPNV4};
use super::options::{Options, FAMILIES};
use anyhow::{ensure, Result};
use netnexus_bgp_codec::{
    self as bgp, afi, mpls, safi, Attributes, BgpUpdate, Context, MonitoredEncoding, Nlri, Origin,
};
use netnexus_bmp_codec::{encode, peer_flags, rib_counter, Peer};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpStream};
use std::time::{Duration, Instant};

const PEERS_PER_SUBNET: u64 = 250;
const PEER_AS_BASE: u32 = 64512;
const REMOTE_PORT_BASE: u16 = 40000;
const VPNV4_RD_BASE: u32 = 1000;
const VPNV6_RD_BASE: u32 = 2000;
const PEER_LABEL_BASE: u32 = 1000;
const LOCAL_LABEL: u32 = 3000;
const IPV4_FIRST_OCTET: u64 = 10;
const IPV4_LAST_UNICAST: u64 = 223;
const PROGRESS_INTERVAL: Duration = Duration::from_secs(2);
const MIB: f64 = 1_048_576.0;

fn number(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index != 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

struct Source {
    peer: Peer,
    index: Option<u64>,
    block_start: u64,
    count: u64,
}

impl Source {
    fn new(o: &Options, index: Option<u64>) -> Self {
        let per_family = o.routes / o.families.len() as u64;
        let size = per_family.max(o.local_routes).max(1);
        let block = match (o.unique_prefixes, index) {
            (true, Some(peer)) => peer,
            (true, None) => o.peers,
            (false, Some(_)) => 0,
            (false, None) => 1,
        };
        let peer = match index {
            Some(id) => frames::peer(
                Ipv4Addr::new(
                    10,
                    255,
                    (id / PEERS_PER_SUBNET) as u8,
                    (1 + id % PEERS_PER_SUBNET) as u8,
                ),
                PEER_AS_BASE.wrapping_add(id as u32),
                peer_flags::POST_POLICY,
            ),
            None => frames::local(0),
        };
        Self {
            peer,
            index,
            block_start: block.saturating_mul(size),
            count: if index.is_some() {
                per_family
            } else {
                o.local_routes
            },
        }
    }

    fn attrs(&self, family: Family) -> Result<Attributes> {
        let (as_path, local_pref, community) = if let Some(i) = self.index {
            let asn = self.peer.asn;
            let assigned = 100 + (i % 10) as u32;
            ensure!(
                u16::try_from(asn).is_ok(),
                "Invalid standard BGP community: {asn}:{assigned}"
            );
            (
                vec![asn, 65100 + (i % 7) as u32, 65200 + (i % 13) as u32],
                100,
                (asn << 16) | assigned,
            )
        } else {
            (vec![65000, 65100], 200, (65000 << 16) | 1)
        };
        let hop = if family.afi == afi::IPV6 {
            IpAddr::V6(Ipv6Addr::new(
                0x2001,
                0xdb8,
                0xff,
                0,
                0,
                0,
                0,
                (self.index.unwrap_or(0) + 1) as u16,
            ))
        } else if self.index.is_none() {
            Ipv4Addr::new(10, 255, 255, 1).into()
        } else {
            self.peer.address
        };
        Ok(Attributes {
            origin: Some(Origin::Igp),
            next_hop: Some(hop),
            local_pref: Some(local_pref),
            as_path,
            communities: vec![community],
            ..Default::default()
        })
    }

    fn prefix(&self, family: Family, index: u64, withdraw: bool) -> Result<Nlri> {
        let global = self.block_start.saturating_add(index);
        let mut route = if family.afi == afi::IPV4 {
            let first = IPV4_FIRST_OCTET + (global >> 16);
            ensure!(first <= IPV4_LAST_UNICAST, "IPv4 prefix space exhausted; lower --routes/--loc-rib-routes/--peers or drop --unique-prefixes");
            Nlri::ip(
                Ipv4Addr::new(first as u8, (global >> 8) as u8, global as u8, 0).into(),
                24,
            )?
        } else {
            let [a, b, c, d] = (global as u32).to_be_bytes();
            let addr = Ipv6Addr::from([0x20, 1, 1, a, b, c, d, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            Nlri::ip(addr.into(), 64)?
        };
        if family.safi == safi::VPN_UNICAST {
            let rd_base = if family == VPNV4 {
                VPNV4_RD_BASE
            } else {
                VPNV6_RD_BASE
            };
            route.family = family;
            route.rd = Some(frames::rd(self.index.map_or(1, |i| rd_base + i as u32)));
            // The scale peer sends the withdrawal label with the bottom bit set.
            route.labels.push(if withdraw {
                mpls::WITHDRAWAL_LABEL >> mpls::LABEL_SHIFT
            } else {
                self.index
                    .map_or(LOCAL_LABEL, |i| PEER_LABEL_BASE + i as u32)
            });
        }
        Ok(route)
    }

    fn batch(&self, family: Family, start: u64, count: u64, withdraw: bool) -> Result<Vec<u8>> {
        let mut update = BgpUpdate::default();
        if !withdraw {
            update.attributes = self.attrs(family)?;
        }
        let routes = if withdraw {
            &mut update.withdrawn
        } else {
            &mut update.announced
        };
        for i in start..start + count {
            routes.push(self.prefix(family, i, withdraw)?);
        }
        bgp::encode_monitored_update(
            &update,
            &Context::default(),
            MonitoredEncoding {
                origin_before_mp_reach: true,
                extended_mp_unreach: true,
            },
        )
    }

    // All NLRIs in one fixture table have the same width. A sample larger
    // than a one-byte attribute length ensures that MP_REACH/MP_UNREACH use
    // their final header widths. Ask the shared codec for the actual overhead,
    // including the different AS paths for Peer and Loc-RIB announcements.
    fn capacity(&self, family: Family, requested: u64, withdraw: bool) -> Result<u64> {
        const EXTENDED_SAMPLE: u64 = u8::MAX as u64 + 1;
        if requested <= EXTENDED_SAMPLE {
            return Ok(requested);
        }
        let route = self.prefix(family, 0, withdraw)?;
        let width = bgp::encode_nlri(&route, &Context::default())?.len() as u64;
        let sample = self.batch(family, 0, EXTENDED_SAMPLE, withdraw)?;
        let remaining = (bgp::MAX_MONITORED_UPDATE_LEN - sample.len()) as u64;
        Ok(requested.min(EXTENDED_SAMPLE + remaining / width))
    }

    fn send(mut self, o: &Options, output: &mut Output<'_>) -> Result<()> {
        let vrf = self.index.is_none().then_some(GLOBAL);
        output.send(frames::peer_up(
            &self.peer,
            &o.families,
            None,
            vrf,
            Ipv4Addr::new(10, 255, 255, 254),
            REMOTE_PORT_BASE.wrapping_add(self.index.unwrap_or(0) as u16),
        )?)?;
        let report = Report {
            vrf,
            ..Default::default()
        };
        for &family in &o.families {
            for withdraw in [false, true] {
                let limit = match (withdraw, self.index) {
                    (false, _) => self.count,
                    (true, Some(_)) => {
                        (u128::from(self.count) * u128::from(o.withdraw_percent) / 100) as u64
                    }
                    (true, None) => 0,
                };
                let capacity = self.capacity(family, o.batch.min(limit), withdraw)?;
                let mut start = 0;
                while start < limit {
                    // Split only within each requested batch. A partial tail
                    // stays with that batch even if another batch follows.
                    let end = start + o.batch.min(limit - start);
                    while start < end {
                        let count = capacity.min(end - start);
                        let update = self.batch(family, start, count, withdraw)?;
                        self.peer.timestamp_seconds = frames::now();
                        if withdraw {
                            output.routes -= count;
                        } else {
                            output.routes += count;
                        }
                        output.send(report.encode(&self.peer, &update)?)?;
                        start += count;
                    }
                }
                if !withdraw {
                    self.peer.timestamp_seconds = frames::now();
                    output.send(report.encode(&self.peer, &frames::eor(family)?)?)?;
                }
            }
        }
        self.peer.timestamp_seconds = frames::now();
        let counter = if self.index.is_some() {
            rib_counter::POST_IN
        } else {
            rib_counter::LOCAL
        };
        output.send(frames::statistics(
            &self.peer,
            &o.families,
            &[(counter, self.count)],
        )?)
    }
}

struct Output<'a> {
    stream: Option<&'a mut TcpStream>,
    start: Instant,
    last_report: Instant,
    peers: u64,
    completed: u64,
    routes: u64,
    frames: u64,
    bytes: u64,
}

impl Output<'_> {
    fn send(&mut self, bytes: Vec<u8>) -> Result<()> {
        if let Some(stream) = self.stream.as_mut() {
            stream
                .write_all(&bytes)
                .map_err(|_| anyhow::anyhow!("BMP connection closed while sending"))?;
        }
        self.bytes += bytes.len() as u64;
        self.frames += 1;
        if self.stream.is_some() && self.last_report.elapsed() >= PROGRESS_INTERVAL {
            self.last_report = Instant::now();
            println!(
                "progress: peers={}/{} routes={} {:.1} MiB {} routes/s",
                self.completed,
                self.peers,
                number(self.routes),
                self.bytes as f64 / MIB,
                self.rate()
            );
        }
        Ok(())
    }

    fn rate(&self) -> String {
        let elapsed = self.start.elapsed().as_millis().max(1) as f64 / 1000.0;
        number((self.routes as f64 / elapsed).round() as u64)
    }
}

pub(super) fn plan(o: &Options) -> Result<()> {
    let n = o.families.len() as u64;
    let peer_routes = (o.routes / n * n).checked_mul(o.peers);
    let local = o.local_routes.checked_mul(n);
    let Some((peer, local, total)) = peer_routes
        .zip(local)
        .and_then(|(p, l)| p.checked_add(l).map(|t| (p, l, t)))
    else {
        anyhow::bail!("Route count overflow");
    };
    let names: Vec<_> = o
        .families
        .iter()
        .filter_map(|family| {
            FAMILIES
                .iter()
                .find(|(_, f)| f == family)
                .map(|(key, _)| *key)
        })
        .collect();
    println!("scale fixture: peers={} families={} peerRoutes={} locRibRoutes={} total={} batch={} uniquePrefixes={}",
        o.peers, names.join(","), number(peer), number(local), number(total), o.batch, o.unique_prefixes);
    Ok(())
}

pub(super) fn send(o: &Options, stream: Option<&mut TcpStream>) -> Result<()> {
    let start = Instant::now();
    let mut output = Output {
        stream,
        start,
        last_report: start,
        peers: o.peers,
        completed: 0,
        routes: 0,
        frames: 0,
        bytes: 0,
    };
    let description = format!(
        "NetNexus scale fixture: {} peers x {} routes, Loc-RIB {}/family",
        o.peers, o.routes, o.local_routes
    );
    output.send(encode::initiation(&o.sys_name, &description)?)?;
    for i in 0..o.peers {
        Source::new(o, Some(i)).send(o, &mut output)?;
        output.completed += 1;
        if !o.dry && o.interval > 0 {
            std::thread::sleep(Duration::from_millis(o.interval));
        }
    }
    Source::new(o, None).send(o, &mut output)?;
    if o.dry {
        println!(
            "dry run: {} messages, {:.1} MiB",
            number(output.frames),
            output.bytes as f64 / MIB
        );
    } else {
        println!(
            "done: {} route NLRIs, {:.1} MiB in {:.1}s ({} routes/s on the wire)",
            number(output.routes),
            output.bytes as f64 / MIB,
            output.start.elapsed().as_secs_f64(),
            output.rate()
        );
    }
    Ok(())
}
