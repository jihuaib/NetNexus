//! Counterparts to test/ci/bmp_*.js. Exercise the production collector over TCP,
//! using a separate instance directory and real SQLite snapshots in each test.
use netnexus_bgp_codec::{self as bgp, AddressFamily as Family, BgpUpdate, Context, Nlri};
use netnexus_bmp::{Bmp, BmpSettings};
use netnexus_bmp_codec::{self as bmp, peer_flags as flags, tlv_type as tlv, Peer};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::runtime::Runtime;

// Reuse the lab's mock messages. The tests themselves require neither the
// Electron process nor Node, and do not run scripts or copy the wire codecs.
#[path = "../../../tools/netnexus-lab/src/bmp/frames.rs"]
mod frames;
#[path = "../../../tools/netnexus-lab/src/bmp/scenarios.rs"]
mod scenarios;
use frames::{local, peer, Report, ROUTER_ID};

#[path = "ci_bmp/analysis.rs"]
mod analysis;
#[path = "ci_bmp/benchmark.rs"]
mod benchmark;
#[path = "ci_bmp/lifecycle.rs"]
mod lifecycle;
#[path = "ci_bmp/protocol.rs"]
mod protocol;
#[path = "ci_bmp/runtime.rs"]
mod runtime;
#[path = "ci_bmp/storage.rs"]
mod storage;

type Events = Arc<Mutex<Vec<(String, Value)>>>;
struct Lab {
    app: Bmp,
    rt: Runtime,
    root: TempDir,
    events: Events,
    port: u16,
}

fn instance(root: &TempDir, events: Events) -> anyhow::Result<Bmp> {
    Bmp::new(
        root.path(),
        Arc::new(move |name, data| {
            events.lock().unwrap().push((name.to_owned(), data));
        }),
    )
}

fn wait<T: std::fmt::Debug>(mut query: impl FnMut() -> T, predicate: impl Fn(&T) -> bool) -> T {
    let start = Instant::now();
    loop {
        let current = query();
        if predicate(&current) {
            return current;
        }
        assert!(
            start.elapsed() < Duration::from_secs(12),
            "condition timed out, last result {current:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn rows(v: &Value) -> &[Value] {
    v.as_array()
        .unwrap_or_else(|| panic!("expected array, got {v}"))
}

impl Lab {
    fn stopped() -> Self {
        let root = tempfile::tempdir().unwrap();
        let events = Events::default();
        let app = instance(&root, events.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        Self {
            app,
            rt,
            root,
            events,
            port: 0,
        }
    }
    fn start(&mut self, mut config: Value) {
        static BIND: Mutex<()> = Mutex::new(());
        let _guard = BIND.lock().unwrap_or_else(|e| e.into_inner());
        self.port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        config["port"] = json!(self.port);
        self.call("startBmp", vec![config]);
    }
    fn new() -> Self {
        let mut lab = Self::stopped();
        lab.start(json!({"threadCount":2}));
        lab
    }
    fn reopen(&mut self) {
        self.app_shutdown();
        self.app = instance(&self.root, self.events.clone()).unwrap();
    }
    fn app_shutdown(&self) {
        self.rt.block_on(self.app.shutdown());
    }
    fn try_call(&self, method: &str, args: Vec<Value>) -> anyhow::Result<Value> {
        self.rt.block_on(self.app.call(method, args))
    }
    fn call(&self, method: &str, args: Vec<Value>) -> Value {
        self.try_call(method, args)
            .unwrap_or_else(|e| panic!("{method}: {e:#}"))
    }
    fn status(&self) -> Value {
        self.call("getPersistenceStatus", vec![])
    }
    fn clients(&self) -> Value {
        self.call("getClientList", vec![])
    }
    fn page(&self, input: Value) -> Value {
        self.call("getPersistedRoutes", vec![input])
    }
    fn routes(&self) -> Vec<Value> {
        rows(&self.page(json!({"pageSize":10000}))["list"]).to_vec()
    }
    fn count(&self, state: &str, n: usize) {
        wait(
            || self.page(json!({"routeState":state,"pageSize":1}))["total"].clone(),
            |v| *v == n,
        );
    }
    fn online(&self, n: usize) {
        wait(
            || self.clients(),
            |v| rows(v).iter().filter(|c| c["isOnline"] == true).count() == n,
        );
    }
    fn client(&self, name: &str) -> Value {
        rows(&self.clients())
            .iter()
            .find(|c| c["sysName"] == name)
            .unwrap()
            .clone()
    }
    fn open(&self) -> TcpStream {
        let s = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).unwrap();
        s.set_nodelay(true).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        s
    }
    fn connect(&self, name: &str) -> TcpStream {
        let mut s = self.open();
        s.write_all(&init(name)).unwrap();
        wait(
            || self.clients(),
            |v| {
                rows(v)
                    .iter()
                    .any(|c| c["sysName"] == name && c["isOnline"] == true)
            },
        );
        s
    }
    fn seed(&self, name: &str, p: Peer, n: usize) -> TcpStream {
        let mut s = self.connect(name);
        send(&mut s, &[up(p), announce(p, 0, n, 100)]);
        let source = self.client(name)["sourceId"].clone();
        wait(
            || self.page(json!({"sourceId":source,"pageSize":1,"routeState":"active"})),
            |v| v["total"] == n,
        );
        s
    }
    fn files(&self) -> PathBuf {
        self.root.path().join("bmp/routes-v3.clients")
    }
    fn db_path(&self, name: &str) -> PathBuf {
        self.files().join(format!(
            "{}.sqlite3",
            self.client(name)["sourceId"].as_str().unwrap()
        ))
    }
    fn db(&self, name: &str) -> Connection {
        Connection::open_with_flags(
            self.db_path(name),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap()
    }
    fn events(&self, name: &str) -> Vec<Value> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
            .collect()
    }
    fn detail(&self, r: &Value) -> Value {
        let mut args = selector(r);
        args.push(r["routeKey"].clone());
        self.call(
            if r["ribType"] == "loc-rib" {
                "getBgpInstanceRouteDetail"
            } else {
                "getBgpRouteDetail"
            },
            args,
        )
    }
    fn purge(&self, r: &Value) -> Value {
        self.call(
            if r["ribType"] == "loc-rib" {
                "purgeStaleBgpInstanceRoutes"
            } else {
                "purgeStaleBgpRoutes"
            },
            selector(r),
        )["deleted"]
            .clone()
    }
}
impl Drop for Lab {
    fn drop(&mut self) {
        self.app_shutdown();
    }
}

fn selector(r: &Value) -> Vec<Value> {
    let mut args = vec![
        json!({"sourceId":r["sourceId"]}),
        json!({"ownerKey":r["ownerKey"],"scopeId":r["scopeId"],"addrFamilyType":r["addrFamilyType"]}),
    ];
    if r["ribType"] != "loc-rib" {
        args.extend([r["addrFamilyType"].clone(), r["ribType"].clone()]);
    }
    args
}
fn scalar(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}
fn send(s: &mut TcpStream, frames: &[Vec<u8>]) {
    s.write_all(&frames.concat()).unwrap();
}
fn init(name: &str) -> Vec<u8> {
    bmp::encode::initiation(name, "netnexus").unwrap()
}
fn router(id: u8, flags: u8) -> Peer {
    peer(Ipv4Addr::new(192, 0, 2, id), 65000 + u32::from(id), flags)
}
fn remote() -> Peer {
    router(2, flags::NONE)
}
const V4: Family = Family::IPV4_UNICAST;
fn up(p: Peer) -> Vec<u8> {
    frames::peer_up(&p, &[V4], None, None, ROUTER_ID, 50000).unwrap()
}
fn rm(p: Peer, update: Vec<u8>) -> Vec<u8> {
    Report::default().encode(&p, &update).unwrap()
}
fn eor(p: Peer) -> Vec<u8> {
    rm(p, frames::eor(V4).unwrap())
}
fn ip(index: usize) -> Ipv4Addr {
    Ipv4Addr::new(10, (index >> 8) as u8, index as u8, 0)
}
fn packet(first: usize, n: usize, pref: u32) -> Vec<u8> {
    let addrs = (first..first + n).map(ip).collect::<Vec<_>>();
    scenarios::ipv4(&addrs, 1, &[65000, 65001], pref, &[(65000, 100)], None).unwrap()
}
fn announce(p: Peer, first: usize, n: usize, pref: u32) -> Vec<u8> {
    rm(p, packet(first, n, pref))
}
fn withdraw(p: Peer, first: usize, n: usize) -> Vec<u8> {
    let msg = BgpUpdate {
        withdrawn: (first..first + n)
            .map(|i| Nlri::ip(ip(i).into(), 24).unwrap())
            .collect(),
        ..Default::default()
    };
    rm(
        p,
        bgp::encode_message(&bgp::Message::Update(msg), &Context::default()).unwrap(),
    )
}
#[path = "../src/sql_trace.rs"]
mod sql_trace;

fn history(suffix: &str) -> Vec<u8> {
    let key = format!("non-ip-lifecycle-{suffix}");
    scenarios::history()
        .unwrap()
        .into_iter()
        .find(|(name, _)| name == &key)
        .unwrap()
        .1
}

fn all_frames() -> Vec<u8> {
    scenarios::full(25)
        .unwrap()
        .into_iter()
        .flat_map(|(_, p)| p)
        .collect()
}

fn down(p: Peer) -> Vec<u8> {
    let mut frame = up(p);
    frame.truncate(bmp::PEER_BODY_OFFSET);
    frame[bmp::TYPE_OFFSET] = bmp::message::PEER_DOWN;
    frame.push(bmp::peer_down::REMOTE_CLOSED);
    let len = frame.len() as u32;
    frame[1..bmp::TYPE_OFFSET].copy_from_slice(&len.to_be_bytes());
    frame
}
fn consistent(db: &Connection) {
    assert_eq!(
        scalar(db, "SELECT count(*) FROM pragma_foreign_key_check"),
        0
    );
    assert_eq!(scalar(db,"SELECT count(*) FROM attributes a WHERE refs=0 OR refs<>(SELECT count(*) FROM routes WHERE attr=a.id)"),0);
    assert_eq!(scalar(db,"SELECT count(*) FROM annotations m WHERE refs=0 OR refs<>(SELECT count(*) FROM routes WHERE meta=m.id)"),0);
    assert_eq!(scalar(db,"SELECT count(*) FROM scopes s WHERE active<>(SELECT count(*) FROM routes WHERE scope=s.seq AND generation=s.generation)
        OR stale<>(SELECT count(*) FROM routes WHERE scope=s.seq AND generation<s.generation)"),0);
    assert_eq!(scalar(db,"SELECT count(*) FROM history h WHERE remaining=0 OR remaining<>(SELECT count(*) FROM routes r WHERE r.scope=h.scope AND r.generation=h.generation)"),0);
}

fn finish_feed(lab: &Lab, s: &mut TcpStream) {
    // An independent statistics report is acknowledged in FIFO order after
    // the preceding frames have committed. Never depend on TCP read sizes.
    let p = router(254, flags::NONE);
    let marker = |v: &Value| v["session"]["sessionIp"] == "192.0.2.254";
    let prior = lab
        .events("bmp:statisticsReport")
        .iter()
        .filter(|v| marker(v))
        .count();
    s.write_all(&frames::statistics(&p, &[V4], &[(bmp::rib_counter::PRE_IN, 42)]).unwrap())
        .unwrap();
    wait(
        || {
            lab.events("bmp:statisticsReport")
                .iter()
                .filter(|v| marker(v))
                .count()
        },
        |n| *n > prior,
    );
}

fn qp_routes() -> Vec<Nlri> {
    [
        "050218cb0071",
        "0701000218cb0071",
        "080108010218cb0071",
        "080108020218cb0071",
        "080107020218cb0071",
    ]
    .map(|hex| Nlri {
        family: Family {
            afi: bgp::afi::IPV4,
            safi: bgp::safi::QP,
        },
        raw: hex::decode(hex).unwrap(),
        ..Default::default()
    })
    .into()
}

fn update(routes: Vec<Nlri>) -> BgpUpdate {
    BgpUpdate {
        announced: routes,
        attributes: bgp::Attributes {
            origin: Some(bgp::Origin::Igp),
            next_hop: Some(ROUTER_ID.into()),
            as_path: vec![65001],
            ..Default::default()
        },
        ..Default::default()
    }
}

fn report(p: Peer, update: &BgpUpdate) -> Vec<u8> {
    rm(
        p,
        bgp::encode_monitored_update(update, &Context::default(), Default::default()).unwrap(),
    )
}
