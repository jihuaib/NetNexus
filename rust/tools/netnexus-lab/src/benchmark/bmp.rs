//! Fresh BMP server and database per trial. Commit fences are queried through
//! the public API. Construction and post-commit verification are outside timing.
use super::{
    server::{poll, Server},
    sha, summary, Options, DEFAULT_ROUTES,
};
use crate::bmp::{
    frames::{self, Report, GLOBAL, ROUTER_ID},
    scenarios::ipv4,
};
use anyhow::{ensure, Context, Result};
use netnexus_bgp_codec::AddressFamily;
use netnexus_bmp_codec::{encode, Peer};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    net::{Ipv4Addr, TcpStream},
    path::Path,
    thread,
    time::Instant,
};

const PER_PACKET: usize = 50;
const ATTR_GROUPS: usize = 100;
const TIME: u32 = 1_700_000_000;
const FAMILY: AddressFamily = AddressFamily::IPV4_UNICAST;
const PHASES: [&str; 2] = ["first", "repeat"];

pub(super) fn valid_source(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
pub(super) fn writer_index(id: &str, count: usize) -> Result<usize> {
    ensure!(valid_source(id), "invalid source ID");
    Ok(usize::from_str_radix(&id[..8], 16)? % count)
}

fn names(count: usize) -> Result<Vec<String>> {
    let mut names = vec![String::new(); count];
    for i in 0..1000 {
        let name = format!("netnexus-bmp-thread-{i}");
        let digest = sha(&serde_json::to_vec(&json!(["127.0.0.1", name, null]))?);
        names[writer_index(&digest, count)?] = name;
        if names.iter().all(|s| !s.is_empty()) {
            return Ok(names);
        }
    }
    anyhow::bail!("could not select independent source IDs")
}

fn prefix(i: usize) -> Ipv4Addr {
    Ipv4Addr::new(10 + (i >> 16) as u8, (i >> 8) as u8, i as u8, 0)
}

struct Case {
    kind: &'static str,
    label: String,
    peer: Peer,
    names: Vec<String>,
    streams: Vec<Vec<u8>>,
    count: usize,
    threaded: bool,
}

impl Case {
    fn new(routes: usize, kind: &'static str, threads: Option<usize>) -> Result<Self> {
        let clients = threads.unwrap_or(1);
        let mut peer = if kind == "peer" {
            let mut peer = frames::peer(Ipv4Addr::new(192, 0, 2, 2), 65000, 0);
            peer.bgp_identifier = ROUTER_ID;
            peer
        } else {
            frames::local(0)
        };
        peer.timestamp_seconds = TIME;
        let mut trial = Self {
            kind,
            peer,
            label: threads.map_or_else(|| kind.into(), |n| format!("peer-{n}")),
            names: if threads.is_some() {
                names(clients)?
            } else {
                vec![format!("repeated-benchmark-{kind}")]
            },
            streams: Vec::new(),
            count: routes / clients,
            threaded: threads.is_some(),
        };
        for client in 0..clients {
            let offset = client * trial.count;
            let mut data = Vec::new();
            for i in (offset..offset + trial.count).step_by(PER_PACKET) {
                let group = (i / PER_PACKET % ATTR_GROUPS) as u8;
                let networks: Vec<_> = (i..(i + PER_PACKET).min(offset + trial.count))
                    .map(prefix)
                    .collect();
                let update = ipv4(
                    &networks,
                    group + 1,
                    &[65000, 65100, 65200 + u32::from(group)],
                    100 + u32::from(group),
                    &[(65000, u16::from(group))],
                    None,
                )?;
                data.extend(trial.monitor(update)?);
            }
            trial.streams.push(data);
        }
        Ok(trial)
    }
    fn vrf(&self) -> Option<&'static str> {
        (self.kind == "loc-rib").then_some(GLOBAL)
    }
    fn monitor(&self, packet: Vec<u8>) -> Result<Vec<u8>> {
        Report {
            vrf: self.vrf(),
            ..Default::default()
        }
        .encode(&self.peer, &packet)
    }
    fn register(&self, server: &Server) -> Result<Vec<Source>> {
        let mut sockets = Vec::new();
        for name in &self.names {
            let mut socket = TcpStream::connect(server.address)?;
            socket.set_nodelay(true)?;
            socket.set_write_timeout(Some(std::time::Duration::from_secs(120)))?;
            socket.write_all(&encode::initiation(name, "NetNexus local BMP demo data")?)?;
            socket.write_all(&frames::peer_up(
                &self.peer,
                &[FAMILY],
                None,
                self.vrf(),
                Ipv4Addr::new(192, 0, 2, 254),
                50000,
            )?)?;
            sockets.push(socket);
        }
        let (clients, _, _) = poll(
            || server.get("bmp/clients"),
            |v| {
                v.as_array().is_some_and(|a| {
                    self.names.iter().all(|name| {
                        a.iter()
                            .any(|c| c["sysName"] == *name && c["isOnline"] == true)
                    })
                })
            },
        )?;
        let mut unique = HashSet::new();
        self.names
            .iter()
            .zip(sockets)
            .enumerate()
            .map(|(i, (name, socket))| {
                let client = clients
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|c| c["sysName"] == *name)
                    .context("missing client")?;
                let id = client["persistentSourceId"]
                    .as_str()
                    .context("missing persistent source")?;
                ensure!(
                    valid_source(id) && unique.insert(id),
                    "invalid or duplicate source"
                );
                ensure!(
                    writer_index(id, self.names.len())? == i,
                    "wrong writer assignment"
                );
                Ok(Source {
                    id: id.into(),
                    socket,
                    kind: self.kind,
                    offset: i * self.count,
                    count: self.count,
                    previous: vec![],
                })
            })
            .collect()
    }
}

struct Source {
    id: String,
    socket: TcpStream,
    kind: &'static str,
    offset: usize,
    count: usize,
    previous: Vec<Value>,
}

impl Source {
    fn query(&self, server: &Server, key: Option<Ipv4Addr>) -> Result<Value> {
        let mut req =
            json!({"sourceId":self.id,"scopeKind":self.kind,"routeState":"all","pageSize":1});
        if let Some(ip) = key {
            req["legacyRouteKey"] = json!(format!("0|0:0|{ip}|24"))
        }
        server.post("bmp/routes/query", &req)
    }

    fn check(&mut self, server: &Server, n: usize, fence: (Value, usize, f64)) -> Result<Value> {
        let expected = self.count + n + 1;
        ensure!(
            self.query(server, None)?["total"] == expected
                && fence.0["list"][0]["routeState"] == "active",
            "incorrect source count or inactive replay marker"
        );
        let mut samples = Vec::new();
        for i in [
            self.offset,
            self.offset + self.count / 2,
            self.offset + self.count - 1,
        ] {
            let subset = self.query(server, Some(prefix(i)))?;
            let row = &subset["list"][0];
            let g = i / PER_PACKET % ATTR_GROUPS;
            ensure!(
                subset["total"] == 1
                    && row["ip"] == prefix(i).to_string()
                    && row["sourceId"] == self.id
                    && row["nextHop"] == format!("192.0.2.{}", g + 1)
                    && row["localPref"] == 100 + g
                    && row["routeState"] == "active"
                    && row["scopeKind"] == self.kind
                    && row["routeId"]
                        .as_str()
                        .is_some_and(|id| id.parse::<u64>().is_ok_and(|n| n > 0)),
                "invalid sample {i}"
            );
            let seen = |row: &Value| -> Result<_> {
                Ok(chrono::DateTime::parse_from_rfc3339(
                    row["lastSeenAt"].as_str().context("missing timestamp")?,
                )?)
            };
            let last = seen(row)?;
            if n == 1 {
                let old = &self.previous[samples.len()];
                ensure!(
                    row["routeId"] == old["routeId"]
                        && row["firstSeenAt"] == old["firstSeenAt"]
                        && last > seen(old)?,
                    "route {i} was not refreshed in place"
                );
            }
            let mut sample = json!({"index":i});
            for key in [
                "ip",
                "routeId",
                "nextHop",
                "localPref",
                "routeState",
                "lastSeenAt",
                "firstSeenAt",
            ] {
                sample[key] = row[key].clone();
            }
            samples.push(sample);
        }
        self.previous = samples;
        Ok(
            json!({"sourceId":self.id,"persistedTotal":expected,"samples":self.previous,"polls":fence.1,"maxPollMs":fence.2}),
        )
    }

    fn footprint(&self, dir: &Path) -> Result<Value> {
        let root = dir.join("bmp");
        let database = if root.join("routes-v2.sqlite3").is_file() {
            "routes-v2.sqlite3".into()
        } else {
            format!("routes-v3.clients/{}.sqlite3", self.id)
        };
        let size = |suffix: &str| -> Result<u64> {
            let file = root.join(format!("{database}{suffix}"));
            Ok(if file.try_exists()? {
                fs::metadata(file)?.len()
            } else {
                0
            })
        };
        let (main, wal, shm) = (size("")?, size("-wal")?, size("-shm")?);
        ensure!(main > 0, "missing database {database}");
        Ok(json!({"database":database,"main":main,"wal":wal,"shm":shm,"total":main+wal+shm}))
    }
}

fn check_threads(status: &Value, sources: &[Source]) -> Result<()> {
    let clients = sources.len();
    ensure!(
        status["ingestWorkerCount"] == clients
            && status["activeClientCount"] == clients
            && status["clientLimit"] == clients
            && status["acceptingClients"] == false
            && status["clientDatabaseCount"] == clients,
        "thread or connection counts do not match"
    );
    let slots = status["clientThreads"]
        .as_array()
        .context("missing clientThreads")?;
    ensure!(slots.len() == clients, "wrong number of slots");
    for key in ["ingestThreadIds", "writerThreadIds"] {
        let ids = status[key].as_array().context("missing thread IDs")?;
        let unique: HashSet<_> = ids
            .iter()
            .filter_map(|id| id.as_u64().filter(|n| *n > 0))
            .collect();
        ensure!(
            ids.len() == clients && unique.len() == clients,
            "invalid {key}"
        );
    }
    let mut assigned = HashSet::new();
    for (i, source) in sources.iter().enumerate() {
        let row = slots
            .iter()
            .find(|r| r["persistentSourceId"] == source.id)
            .context("missing source")?;
        let slot = row["slot"].as_u64().context("missing slot")? as usize;
        ensure!(
            slot < clients
                && assigned.insert(slot)
                && row["writerIndex"] == i
                && row["writerThreadId"] == status["writerThreadIds"][i]
                && row["threadId"] == status["ingestThreadIds"][slot],
            "parser or writer assignment mismatch"
        );
    }
    Ok(())
}

fn measure(o: &Options, work: &Path, case: &Case, round: usize, report: &mut Value) -> Result<()> {
    let label = &case.label;
    let dir = work.join(format!("{label}-{round}"));
    let clients = case.names.len();
    let server = Server::new(&o.executable, &dir, clients)?;
    let config = if case.threaded {
        &mut report["effectiveConfig"][label]
    } else {
        &mut report["effectiveConfig"]
    };
    ensure!(
        config.is_null() || *config == server.config,
        "effective config changed"
    );
    *config = server.config.clone();
    let mut sources = case.register(&server)?;
    if case.threaded {
        check_threads(&server.get("bmp/persistence")?, &sources)?;
    }
    for (n, phase) in PHASES.iter().enumerate() {
        let marker = Ipv4Addr::new(203, 0, (n + 1) as u8, 0);
        let eor = case.monitor(frames::eor(FAMILY)?)?;
        let mark = case.monitor(ipv4(&[marker], 254, &[65000, 65100], 100, &[], None)?)?;
        let payloads: Vec<_> = case
            .streams
            .iter()
            .map(|bytes| [bytes.as_slice(), &eor, &mark].concat())
            .collect();
        let start = Instant::now();
        let fences = thread::scope(|scope| -> Result<Vec<_>> {
            let mut tasks = Vec::new();
            for (source, bytes) in sources.iter_mut().zip(&payloads) {
                let api = &server;
                tasks.push(scope.spawn(move || {
                    source.socket.write_all(bytes)?;
                    poll(|| source.query(api, Some(marker)), |v| v["total"] == 1)
                }));
            }
            tasks
                .into_iter()
                .map(|task| task.join().map_err(|_| anyhow::anyhow!("sender panic"))?)
                .collect()
        })?;
        let ms = start.elapsed().as_secs_f64() * 1e3;
        let mut results = Vec::new();
        let mut files = Vec::new();
        let mut polls = 0;
        let mut max_ms = 0f64;
        for (source, fence) in sources.iter_mut().zip(fences) {
            polls += fence.1;
            max_ms = max_ms.max(fence.2);
            results.push(source.check(&server, n, fence)?);
            files.push(source.footprint(&dir)?);
        }
        let status = server.get("bmp/persistence")?;
        ensure!(
            status["ready"] == true
                && status["writerWorkerCount"] == clients
                && ["droppedUpdates", "invalidFrames", "writeFailures"]
                    .iter()
                    .all(|key| status[key] == 0),
            "BMP persistence check failed"
        );
        let persisted = o.routes + (n + 1) * clients;
        let total = files
            .iter()
            .map(|f| f["total"].as_u64().unwrap())
            .sum::<u64>();
        let mut row = json!({"round":round,"kind":label,"phase":phase,"routes":o.routes,"milliseconds":ms,
            "routesPerSecond":(o.routes as f64 *1000.0/ms).round() as u64,"persistedTotal":persisted,"marker":marker,
            "fixtureBytes":report["fixtures"][label]["bytes"],"sampleLastSeenAt":results[0]["samples"][0]["lastSeenAt"],
            "polls":polls,"maxPollMs":max_ms,"status":status});
        if case.threaded {
            check_threads(&status, &sources)?;
            let all = server.post(
                "bmp/routes/query",
                &json!({"scopeKind":case.kind,"routeState":"active","pageSize":1}),
            )?;
            ensure!(all["total"] == persisted, "cross-source total mismatch");
            row["clients"] = json!(results);
            row["threadCount"] = json!(clients);
            row["storage"] = json!({"files":files,"total":total});
        } else {
            row["samples"] = results[0]["samples"].take();
            row["sourceId"] = json!(sources[0].id);
            row["storage"] = files.remove(0);
        }
        report["results"].as_array_mut().unwrap().push(row);
        fs::write(
            work.join("partial.json"),
            serde_json::to_vec_pretty(report)?,
        )?;
        println!(
            "{label} {} {phase} {ms:.3} ms, {persisted} routes",
            round + 1
        );
    }
    server.stop()?;
    for source in sources {
        let file = source.footprint(&dir)?;
        ensure!(file["wal"] == 0, "non-empty WAL after shutdown");
        report["closedFiles"].as_array_mut().unwrap().push(json!({
            "kind":label, "round":round, "database":file["database"], "fileBytes":file["main"]
        }));
    }
    Ok(())
}

pub(super) fn run(o: &Options, threaded: bool, work: &Path, report: &mut Value) -> Result<()> {
    let mut cases = Vec::new();
    if threaded {
        ensure!(
            o.routes.is_multiple_of(4 * PER_PACKET),
            "--routes must be a multiple of 4 × packetRoutes"
        );
        for n in [1, 2, 4] {
            cases.push(Case::new(o.routes, "peer", Some(n))?);
        }
    } else {
        for kind in ["peer", "loc-rib"] {
            cases.push(Case::new(o.routes, kind, None)?);
        }
    }
    report["backend"] = json!("netnexus-server");
    report["method"]=json!("Rust TCP senders with a distinct committed marker per source, 25 ms HTTP polling; fresh process and database per trial.");
    report["packetRoutes"] = json!(PER_PACKET);
    report["attributeGroups"] = json!(ATTR_GROUPS);
    report["analysisEnabled"] = json!(false);
    report["results"] = json!([]);
    report["closedFiles"] = json!([]);
    report["fixtures"] = json!({});
    for case in &cases {
        let bytes = case.streams.concat();
        let fixture = json!({"bytes":bytes.len(),"sha256":sha(&bytes)});
        if o.routes == DEFAULT_ROUTES {
            let baseline:Value=serde_json::from_str(include_str!("../../../../../scripts/benchmarks/baselines/bmp_repeated_ingest_1m_m4pro_20261003.json"))?;
            ensure!(
                fixture == baseline["fixtures"][case.kind],
                "fixture differs from historical workload"
            );
        }
        report["fixtures"][&case.label] = fixture;
    }
    println!("Fixtures {}", report["fixtures"]);
    for round in 0..o.rounds {
        for i in 0..cases.len() {
            measure(o, work, &cases[(i + round) % cases.len()], round, report)?;
        }
    }
    let mut summaries = Vec::new();
    for case in &cases {
        for phase in PHASES {
            let ms = report["results"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["kind"] == case.label && r["phase"] == phase)
                .map(|r| r["milliseconds"].as_f64().unwrap())
                .collect();
            let mut stats = summary(ms, o.routes);
            stats["kind"] = json!(case.label);
            stats["phase"] = json!(phase);
            summaries.push(stats);
        }
    }
    report["summary"] = json!(summaries);
    Ok(())
}
