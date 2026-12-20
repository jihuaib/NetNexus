//! End-to-end counterparts to external_api_server and cli_commands. One real
//! collector is queried through both public interfaces and after a restart.
mod ci;
#[path = "ci/services.rs"]
mod services;

#[allow(dead_code)] // The same peer descriptors also support other lab families.
#[path = "../../../tools/netnexus-lab/src/bmp/frames.rs"]
mod frames;

use ci::{check, free_port, Server, HOST, LIMIT};
use netnexus_bgp_codec::{
    self as bgp, AddressFamily, Attributes, BgpUpdate, Context, Nlri, Origin,
};
use netnexus_bmp_codec::{encode, peer_flags, rib_counter};
use serde_json::{json, Value};
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{sleep, timeout},
};

fn packets() -> Vec<u8> {
    let mut out = encode::initiation("ci-router", "mock bmp client").unwrap();
    let family = AddressFamily::IPV4_UNICAST;
    for (peer, ips, kind) in [
        (
            frames::peer(Ipv4Addr::new(192, 0, 2, 2), 65001, peer_flags::NONE),
            (0..30)
                .map(|i| Ipv4Addr::new(10, 44, i, 0))
                .collect::<Vec<_>>(),
            rib_counter::PRE_IN,
        ),
        (
            frames::local(0),
            vec![Ipv4Addr::new(198, 51, 100, 0)],
            rib_counter::LOCAL,
        ),
    ] {
        out.extend(
            frames::peer_up(&peer, &[family], None, None, frames::ROUTER_ID, 50000).unwrap(),
        );
        let update = BgpUpdate {
            announced: ips
                .iter()
                .map(|ip| Nlri::ip((*ip).into(), 24).unwrap())
                .collect(),
            attributes: Attributes {
                origin: Some(Origin::Igp),
                next_hop: Some(Ipv4Addr::new(192, 0, 2, 254).into()),
                as_path: vec![65001, 65002],
                local_pref: Some(100),
                ..Default::default()
            },
            ..Default::default()
        };
        let report = frames::Report::default();
        let bgp = bgp::encode_message(&bgp::Message::Update(update), &Context::default()).unwrap();
        out.extend(report.encode(&peer, &bgp).unwrap());
        out.extend(report.encode(&peer, &frames::eor(family).unwrap()).unwrap());
        out.extend(frames::statistics(&peer, &[family], &[(kind, ips.len() as u64)]).unwrap());
    }
    out
}

struct Access {
    server: Server,
    port: u16,
}

impl Access {
    async fn mode(&self, mode: &str) {
        self.server.config("external-access",json!({"mode":mode,"host":"0.0.0.0","port":self.port,"maxPageSize":50,"cliMaxSessions":2})).await;
        let state = self.server.get("external-access/runtime").await;
        assert_eq!(state["mode"], mode);
        assert_eq!(state["running"], mode != "none");
    }
    fn url(&self, path: &str) -> String {
        format!("http://{HOST}:{}/api/v1/{path}", self.port)
    }
    fn request(&self, path: &str, body: &Value) -> reqwest::RequestBuilder {
        let url = self.url(&format!("bmp/{path}"));
        if body.is_null() {
            self.server.client.get(url)
        } else {
            self.server.client.post(url).json(body)
        }
    }
    async fn query(&self, path: &str, body: Value) -> Value {
        check(self.request(path, &body), 200).await
    }
    async fn wait(&self, path: &str, body: Value, ready: impl Fn(&Value) -> bool) -> Value {
        timeout(LIMIT, async {
            loop {
                let v = self.query(path, body.clone()).await;
                if ready(&v) {
                    return v;
                }
                sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {path}"))
    }

    async fn errors(&self) {
        let client = &self.server.client;
        let status = check(client.get(self.url("status")), 200).await;
        assert_eq!(status["host"], HOST);
        assert_eq!(status["port"], self.port);
        assert_eq!(status["modules"], json!(["bmp"]));
        assert_eq!(
            check(client.get(self.url("no-such-route")), 404).await,
            "ROUTE_NOT_FOUND"
        );
        assert_eq!(
            check(self.request("routes", &Value::Null), 405).await,
            "METHOD_NOT_ALLOWED"
        );
        assert_eq!(
            check(
                client.post(self.url("bmp/sessions")).body("{\"client\":"),
                400
            )
            .await,
            "INVALID_JSON"
        );
        assert_eq!(
            check(
                self.request("persistence/routes", &json!({"pageSize":51})),
                400
            )
            .await,
            "INVALID_PARAMETER"
        );
        assert_eq!(
            check(
                self.request("sessions", &json!({"padding":"x".repeat(65536)})),
                413
            )
            .await,
            "REQUEST_TOO_LARGE"
        );
    }
    async fn persistence(&self, keys: &[String]) {
        self.wait("persistence/status", Value::Null, |v| {
            v["ready"] == true && v["currentRoutes"] == keys.len()
        })
        .await;
        let filter = json!({"routeState":"all","pageSize":20,"includeTotal":true});
        let first = self.query("persistence/routes", filter.clone()).await;
        assert_eq!(first["total"], keys.len());
        assert_eq!(first["hasMore"], true);
        assert!(first["nextCursor"].is_string());
        let mut rest = filter;
        rest["cursor"] = first["nextCursor"].clone();
        let last = self.query("persistence/routes", rest).await;
        assert_eq!(last["hasMore"], false);
        let mut actual = route_keys(&first);
        assert_eq!(actual.len(), 20);
        actual.extend(route_keys(&last));
        actual.sort();
        assert_eq!(actual, keys);
    }
}

fn route_keys(page: &Value) -> Vec<String> {
    page["list"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["routeKey"].as_str().unwrap().to_owned())
        .collect()
}

const PROMPT: &str = "<NetNexus> ";
struct Cli(TcpStream);
impl Cli {
    async fn read(&mut self, marker: &str) -> String {
        timeout(LIMIT, async {
            let mut bytes = vec![];
            let mut chunk = [0; 4096];
            while !bytes.ends_with(marker.as_bytes()) {
                let n = self.0.read(&mut chunk).await.unwrap();
                assert_ne!(n, 0, "CLI ended before {marker}");
                bytes.extend_from_slice(&chunk[..n]);
                assert!(bytes.len() < 1024 * 1024);
            }
            bytes.truncate(bytes.len() - marker.len());
            String::from_utf8(bytes).unwrap()
        })
        .await
        .unwrap()
    }
    async fn cmd(&mut self, input: &str, marker: &str) -> String {
        self.0
            .write_all(format!("show bmp {input}\r").as_bytes())
            .await
            .unwrap();
        let text = self.read(marker).await;
        assert!(!text.contains("Error:"), "{text}");
        text.split_once("\r\n").unwrap().1.trim().to_string()
    }
    async fn id(&mut self, cmd: &str, expected: &str) -> u64 {
        let out = self.cmd(cmd, PROMPT).await;
        assert!(out.contains(expected), "{out}");
        out.lines()
            .find_map(|line| line.split_whitespace().next()?.parse().ok())
            .unwrap_or_else(|| panic!("{out}"))
    }
}

async fn cli_commands(peer: &Value, local: &Value, stats: &[Value]) {
    let mut cli = Cli(TcpStream::connect((HOST, 3788)).await.unwrap());
    // Negotiate Telnet before decoding UTF-8 text (WILL ECHO, WILL SUPPRESS-GO-AHEAD).
    let mut greeting = [0; 6];
    timeout(LIMIT, cli.0.read_exact(&mut greeting))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(greeting, [255, 251, 1, 255, 251, 3]);
    assert!(cli.read(PROMPT).await.contains("Welcome to NetNexus CLI"));
    assert!(cli
        .cmd("status", PROMPT)
        .await
        .contains("BMP running: true"));
    let client = format!("client-id {}", cli.id("client", "ci-router").await);
    let session = cli.id(&format!("session {client}"), "192.0.2.2").await;
    let instance = cli.id(&format!("instance {client}"), "").await;
    for (kind, expected) in ["session", "instance"].into_iter().zip(stats) {
        let list = format!("statistic {kind} {client}");
        let id = cli.id(&list, "").await;
        let report = cli
            .cmd(&format!("{list} report-id {id} verbose"), PROMPT)
            .await;
        assert_eq!(
            serde_json::from_str::<Value>(&report).unwrap()["statistics"],
            *expected
        );
    }
    let input = format!("route {client} session-id {session} af ipv4-unc rib pre-adj-rib-in");
    let first = cli
        .cmd(&input, "--More-- 25/30 (Space/Enter: next, q: quit)")
        .await;
    cli.0.write_all(b" ").await.unwrap();
    let next = cli.read(PROMPT).await;
    assert!(next.contains("Page: 2, PageSize: 25, Total: 30, Displayed: 30"));
    for (index, key) in route_keys(peer).iter().enumerate() {
        assert!(
            if index < 25 { &first } else { &next }.contains(key),
            "{key}"
        );
    }
    for (command, page) in [
        (input, peer),
        (format!("route {client} instance-id {instance}"), local),
    ] {
        let key = page["detail"]["routeKey"].as_str().unwrap();
        let detail = cli
            .cmd(&format!("{command} route-key {key} verbose"), PROMPT)
            .await;
        assert_eq!(
            serde_json::from_str::<Value>(&detail).unwrap(),
            page["detail"]
        );
    }
}

#[tokio::test]
async fn external_api_server_and_cli_commands() {
    let server = Server::launch().await;
    let port = free_port();
    server
        .config(
            "bmp",
            json!({"port":port,"threadCount":1,"bmpV4TlvDraft":20,"authType":"none"}),
        )
        .await;
    server.bmp(true).await;
    let path = "external-access/config";
    let initial = server.get(path).await;
    assert_eq!(initial["config"]["mode"], "none");
    check(
        server
            .client
            .get(format!("{}/api/v2/{path}", server.origin)),
        401,
    )
    .await;
    let api = Access {
        server,
        port: free_port(),
    };
    api.mode("http").await;
    let s = &api.server;
    check(
        s.put(path, json!({"mode":"none"}))
            .header("If-Match", initial["revision"].to_string()),
        409,
    )
    .await;
    let current = s.get(path).await;
    let occupied = reqwest::Url::parse(&s.origin).unwrap().port().unwrap();
    check(
        s.put(path, json!({"mode":"http","port":occupied}))
            .header("If-Match", current["revision"].to_string()),
        400,
    )
    .await;
    assert_eq!(s.get(path).await, current);
    api.errors().await;
    assert_eq!(api.query("status", Value::Null).await["running"], true);
    let mut source = TcpStream::connect((HOST, port)).await.unwrap();
    source.write_all(&packets()).await.unwrap();
    let clients = api
        .wait("clients", Value::Null, |v| v[0]["sysName"] == "ci-router")
        .await;
    let selector = json!({"client":clients[0]});
    let mut pages = vec![];
    let mut stats = vec![];
    for (kind, path, count) in [
        ("session", "routes", 30),
        ("instance", "instances/routes", 1),
    ] {
        let rows = api
            .wait(&format!("{kind}s"), selector.clone(), |v| {
                v[0]["routeSummary"]["active"] == count
            })
            .await;
        let mut input = selector.clone();
        input[kind] = rows[0].clone();
        if kind == "session" {
            assert_eq!(rows[0]["sessionAs"], 65001);
            assert_eq!(rows[0]["sessionIp"], "192.0.2.2");
            input["af"] = json!(1);
            input["ribType"] = json!(1);
        } else {
            assert_eq!(rows[0]["addrFamilyType"], 1);
        }
        input["pageSize"] = json!(32);
        let mut page = api.query(path, input.clone()).await;
        assert_eq!(page["total"], count);
        assert_eq!(
            page["summary"],
            json!({"active":count,"stale":0,"total":count})
        );
        let mut ips: Vec<_> = page["list"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["ip"].as_str().unwrap().to_owned())
            .collect();
        let mut expected = if kind == "session" {
            (0..30).map(|i| format!("10.44.{i}.0")).collect()
        } else {
            vec!["198.51.100.0".to_owned()]
        };
        expected.sort();
        ips.sort();
        assert_eq!(ips, expected);
        input["routeKey"] = page["list"][0]["routeKey"].clone();
        let detail = api.query(&format!("{path}/detail"), input.clone()).await;
        assert_eq!(detail["routeKey"], input["routeKey"]);
        assert_eq!(detail["ip"], page["list"][0]["ip"]);
        assert_eq!(detail["mask"], 24);
        assert_eq!(detail["routeState"], "active");
        assert_eq!(detail["nextHop"], "192.0.2.254");
        assert_eq!(detail["localPref"], 100);
        assert!(detail.get("summary").is_none());
        page["detail"] = detail;
        pages.push(page);
        let reports = api
            .wait(&format!("statistics/{kind}"), selector.clone(), |v| {
                v[0]["statistics"][0]["value"].is_number()
            })
            .await;
        assert_eq!(reports[0]["statistics"][0]["value"], count);
        stats.push(reports[0]["statistics"].clone());
    }
    let mut keys: Vec<_> = pages.iter().flat_map(route_keys).collect();
    keys.sort();
    api.persistence(&keys).await;
    api.mode("cli").await;
    cli_commands(&pages[0], &pages[1], &stats).await;
    api.mode("http").await;
    s.bmp(false).await;
    for (path, body) in [
        ("clients", Value::Null),
        ("persistence/status", Value::Null),
        ("persistence/routes", json!({"routeState":"all"})),
    ] {
        assert_eq!(
            check(api.request(path, &body), 409).await,
            "BMP_NOT_RUNNING"
        );
    }
    assert_eq!(api.query("status", Value::Null).await["running"], false);
    s.bmp(true).await;
    api.persistence(&keys).await;
    s.bmp(false).await;
    api.mode("none").await;
    api.server.shutdown().await;
}
