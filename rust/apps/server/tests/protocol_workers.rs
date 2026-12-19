//! Exercise the installed worker entry point and real sockets through a separate server.
use reqwest::{Client, RequestBuilder};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    net::{SocketAddr, TcpListener, UdpSocket},
    process::Stdio,
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpStream,
    process::{Child, Command},
    time::{sleep, timeout},
};

const LIMIT: Duration = Duration::from_secs(15);
const PROTOCOLS: [&str; 5] = ["FTP", "TFTP", "BGP", "BMP", "Syslog"];

struct Server {
    child: Child,
    pid: u32,
    client: Client,
    api: String,
    token: String,
    workers: BTreeMap<String, u32>,
    ports: BTreeMap<&'static str, SocketAddr>,
    directory: TempDir,
}

async fn data(request: RequestBuilder) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let mut body = response.json::<Value>().await.unwrap();
    assert!(status.is_success(), "{status}: {}", body["msg"]);
    assert_eq!(body["status"], "success");
    body["data"].take()
}

fn udp(protocol: &str) -> bool {
    matches!(protocol, "TFTP" | "Syslog")
}

#[cfg(unix)]
fn in_test_group(pid: u32, server: u32) -> bool {
    // This process group was created exclusively for this test's server.
    pid > 1 && pid <= i32::MAX as u32 && unsafe { libc::getpgid(pid as i32) } == server as i32
}

#[cfg(unix)]
fn signal(pid: u32, server: u32, sig: i32) {
    assert!(
        in_test_group(pid, server),
        "PID {pid} is not a test process"
    );
    // Only a single positive PID from our isolated process group is signalled.
    assert_eq!(unsafe { libc::kill(pid as i32, sig) }, 0);
}

#[cfg(unix)]
impl Drop for Server {
    fn drop(&mut self) {
        // Also clean up a defective worker if an assertion failed after killing the parent.
        if std::thread::panicking() {
            for &pid in self.workers.values() {
                if in_test_group(pid, self.pid) {
                    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
                }
            }
        }
    }
}

impl Server {
    async fn launch() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_netnexus-server"));
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command
            .args([
                "--listen",
                "127.0.0.1:0",
                "--syslog-loopback",
                "--transfer-loopback",
                "--data-dir",
            ])
            .arg(directory.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = child.id().unwrap();
        let mut lines = BufReader::new(child.stdout.as_mut().unwrap()).lines();
        let line = timeout(LIMIT, lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("server exited at startup");
        let origin = line.strip_prefix("Listening on ").unwrap();
        assert!(origin.starts_with("http://127.0.0.1:"));
        let api = format!("{origin}/api/v2");
        let client = Client::builder().no_proxy().timeout(LIMIT).build().unwrap();
        let code = fs::read_to_string(directory.path().join("access-token")).unwrap();
        let login = data(
            client
                .post(format!("{api}/session"))
                .json(&json!({"code":code})),
        )
        .await;
        let token = login["token"].as_str().unwrap().to_owned();
        Self {
            child,
            pid,
            client,
            api,
            token,
            workers: BTreeMap::new(),
            ports: BTreeMap::new(),
            directory,
        }
    }

    async fn get(&self, path: &str) -> Value {
        data(
            self.client
                .get(format!("{}/{path}", self.api))
                .bearer_auth(&self.token),
        )
        .await
    }

    async fn put(&self, path: &str, body: &Value, revision: Option<u64>) -> Value {
        let mut request = self
            .client
            .put(format!("{}/{path}", self.api))
            .bearer_auth(&self.token)
            .json(body);
        if let Some(revision) = revision {
            request = request.header("If-Match", revision);
        }
        data(request).await
    }

    async fn processes(&self) -> BTreeMap<String, u32> {
        let snapshot = self.get("processes").await;
        assert_eq!(snapshot["app"]["pid"], self.pid);
        let processes = snapshot["processes"].as_array().unwrap();
        assert!(processes.iter().any(|row| row["pid"] == self.pid));
        let mut pids = HashSet::from([self.pid]);
        let mut workers = BTreeMap::new();
        for row in processes {
            let name = row["displayName"].as_str().unwrap();
            if PROTOCOLS.contains(&name) || matches!(name, "TCP 工具" | "UDP 工具") {
                let pid = u32::try_from(row["pid"].as_u64().unwrap()).unwrap();
                assert!(
                    pid > 1 && pids.insert(pid),
                    "invalid or shared PID for {name}"
                );
                #[cfg(unix)]
                assert!(
                    in_test_group(pid, self.pid),
                    "{name} PID is outside the test"
                );
                assert!(workers.insert(name.to_owned(), pid).is_none());
            }
        }
        workers
    }

    async fn start_all(&mut self) {
        assert!(self.processes().await.is_empty());
        let root = self.get("status").await["transferRoot"].clone();
        for name in PROTOCOLS {
            let protocol = name.to_ascii_lowercase();
            let addr = if udp(name) {
                UdpSocket::bind("127.0.0.1:0")
                    .unwrap()
                    .local_addr()
                    .unwrap()
            } else {
                TcpListener::bind("127.0.0.1:0")
                    .unwrap()
                    .local_addr()
                    .unwrap()
            };
            let port = addr.port();
            let config = match name {
                "BGP" => json!({"port":port, "listenIp":"127.0.0.1", "localAs":64512,
                    "routerId":"192.0.2.1", "addressFamily":[1]}),
                "BMP" => json!({"port":port, "threadCount":1, "authType":"none"}),
                "Syslog" => json!({"port":port, "enableUdp":true, "enableTcp":false}),
                "TFTP" => json!({"port":port, "rootDir":root}),
                "FTP" => json!({"port":port}),
                _ => unreachable!(),
            };
            let saved = self
                .put(&format!("{protocol}/config"), &config, Some(0))
                .await;
            let mut start = json!({"running":true, "revision":saved["revision"]});
            if name == "FTP" {
                start["user"] =
                    json!({"username":"test", "password":"process-test-only","rootDir":root});
            }
            let active = self.put(&format!("{protocol}/runtime"), &start, None).await;
            assert_eq!(active["running"], true, "{protocol}");
            self.ports.insert(name, addr);
            self.assert_active(name).await;
        }
        self.workers = self.processes().await;
        assert_eq!(self.workers.len(), PROTOCOLS.len(), "{:?}", self.workers);
    }

    async fn assert_active(&self, name: &str) {
        let runtime = self
            .get(&format!("{}/runtime", name.to_ascii_lowercase()))
            .await;
        assert_eq!(runtime["running"], true, "{name}");
        let addr = self.ports[name];
        if udp(name) {
            assert_eq!(
                UdpSocket::bind(addr).unwrap_err().kind(),
                std::io::ErrorKind::AddrInUse
            );
        } else {
            timeout(LIMIT, TcpStream::connect(addr))
                .await
                .unwrap()
                .unwrap();
        }
    }

    async fn assert_released(&self) {
        timeout(LIMIT, async {
            loop {
                let released = self.ports.iter().all(|(name, addr)| {
                    if udp(name) {
                        UdpSocket::bind(addr).is_ok()
                    } else {
                        TcpListener::bind(addr).is_ok()
                    }
                });
                #[cfg(unix)]
                let released = released
                    && self.workers.values().all(|&pid| {
                        // In containers an orphan may remain a zombie until PID 1 reaps it.
                        #[cfg(target_os = "linux")]
                        if fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| {
                            s.rsplit_once(") ")
                                .is_some_and(|(_, rest)| rest.starts_with("Z "))
                        }) {
                            return true;
                        }
                        !in_test_group(pid, self.pid)
                    });
                if released {
                    return;
                }
                sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("workers or listeners outlived the server");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn worker_crash_isolated_manual_restart_and_graceful_shutdown() {
    let mut server = Server::launch().await;
    server.start_all().await;
    let old = server.workers["TFTP"];
    signal(old, server.pid, libc::SIGKILL);
    timeout(LIMIT, async {
        while UdpSocket::bind(server.ports["TFTP"]).is_err() || in_test_group(old, server.pid) {
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("TFTP worker was not reaped");
    assert!(server.child.try_wait().unwrap().is_none());
    assert_eq!(server.get("tftp/runtime").await["running"], false);
    let remaining = server.processes().await;
    for &name in server.ports.keys() {
        if name != "TFTP" {
            assert_eq!(remaining[name], server.workers[name]);
            server.assert_active(name).await;
        }
    }
    let saved = server.get("tftp/config").await;
    let start = json!({"running":true, "revision":saved["revision"]});
    server.put("tftp/runtime", &start, None).await;
    server.assert_active("TFTP").await;
    server.workers = server.processes().await;
    assert_ne!(server.workers["TFTP"], old);
    assert_eq!(server.workers.len(), PROTOCOLS.len());

    signal(server.pid, server.pid, libc::SIGTERM);
    let status = timeout(LIMIT, server.child.wait()).await.unwrap().unwrap();
    assert!(status.success(), "server exited with {status}");
    server.assert_released().await;
}

#[tokio::test]
async fn abrupt_host_exit_releases_workers_and_listeners() {
    let mut server = Server::launch().await;
    server.start_all().await;
    server.child.kill().await.unwrap();
    server.assert_released().await;
}

#[tokio::test]
async fn socket_workers_serve_distinct_operators_and_recover_independently() {
    use tokio::io::AsyncReadExt;
    let mut server = Server::launch().await;
    let client = server.client.clone();
    let api = server.api.clone();
    let post = |action: &str, input: Value| {
        data(
            client
                .post(format!("{api}/tools/{action}"))
                .bearer_auth(&server.token)
                .json(&input),
        )
    };
    let initial = server.get("tools/sockets").await;
    assert!(initial["tcp"].is_null() && initial["udp"].is_null());
    assert!(server.processes().await.is_empty());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let options = json!({"host":"127.0.0.1","port":listener.local_addr().unwrap().port()});
    let tcp = post("tcp/connect", options.clone()).await;
    let (mut stream, _) = timeout(LIMIT, listener.accept()).await.unwrap().unwrap();
    let receiver = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let udp = post(
        "udp/open",
        json!({"host":"127.0.0.1","port":receiver.local_addr().unwrap().port()}),
    )
    .await;
    let active = timeout(LIMIT, async {
        loop {
            let current = server.get("tools/sockets").await;
            if current["tcp"]["state"] == "connected" && current["udp"]["state"] == "listening" {
                break current;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(active["tcp"]["id"], tcp["id"]);
    assert_eq!(active["udp"]["id"], udp["id"]);
    server.workers = server.processes().await;
    assert_ne!(server.workers["TCP 工具"], server.workers["UDP 工具"]);

    let code = fs::read_to_string(server.directory.path().join("access-token")).unwrap();
    let other = data(
        client
            .post(format!("{api}/session"))
            .json(&json!({"code":code})),
    )
    .await;
    let other = other["token"].as_str().unwrap();
    let isolated = data(
        client
            .get(format!("{api}/tools/sockets"))
            .bearer_auth(other),
    )
    .await;
    assert!(isolated["tcp"].is_null() && isolated["udp"].is_null());
    let closed = data(
        client
            .post(format!("{api}/tools/tcp/close"))
            .bearer_auth(other)
            .json(&json!({"id":tcp["id"]})),
    )
    .await;
    assert_eq!(closed["closed"], false);
    let payload = "z".repeat(32 * 1024);
    post("tcp/send", json!({"id":tcp["id"], "data":payload})).await;
    let mut received = vec![0; payload.len()];
    timeout(LIMIT, stream.read_exact(&mut received))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(received, payload.as_bytes());

    #[cfg(unix)]
    {
        let old = server.workers["TCP 工具"];
        signal(old, server.pid, libc::SIGKILL);
        timeout(LIMIT, async {
            while in_test_group(old, server.pid) {
                sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .unwrap();
        let snapshot = server.get("tools/sockets").await;
        assert!(snapshot["tcp"].is_null());
        assert!(snapshot["tcpSeq"].as_u64().unwrap() > active["tcpSeq"].as_u64().unwrap());
        assert_eq!(snapshot["udp"], active["udp"]);
        let restarted = post("tcp/connect", options).await;
        assert_ne!(restarted["id"], tcp["id"]);
        assert!(restarted["seq"].as_u64().unwrap() > snapshot["tcpSeq"].as_u64().unwrap());
        let (_peer, _) = timeout(LIMIT, listener.accept()).await.unwrap().unwrap();
        let workers = server.processes().await;
        assert_ne!(workers["TCP 工具"], old);
        assert_eq!(workers["UDP 工具"], server.workers["UDP 工具"]);
        server.workers = workers;
    }
    post("udp/send", json!({"id":udp["id"],"data":"alive"})).await;
    let mut buf = [0; 16];
    let len = timeout(LIMIT, receiver.recv(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&buf[..len], b"alive");
    server.child.kill().await.unwrap();
    server.assert_released().await;
    UdpSocket::bind((
        "127.0.0.1",
        active["udp"]["localPort"].as_u64().unwrap() as u16,
    ))
    .unwrap();
}

#[tokio::test]
async fn failed_bind_and_deliberate_stop_release_listener_processes() {
    let mut server = Server::launch().await;
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = busy.local_addr().unwrap().port();
    let saved = server
        .put("ftp/config", &json!({"port":port}), Some(0))
        .await;
    let root = server.get("status").await["transferRoot"].clone();
    let start = json!({"running":true, "revision":saved["revision"],
        "user":{"username":"transfer","rootDir":root,"password":"temporary FTP test password"}});
    let refusal = server
        .client
        .put(format!("{}/ftp/runtime", server.api))
        .bearer_auth(&server.token)
        .json(&start)
        .send()
        .await
        .unwrap();
    assert_eq!(refusal.status(), reqwest::StatusCode::BAD_REQUEST);
    assert!(server.processes().await.is_empty());
    drop(busy);
    let first = server.put("ftp/runtime", &start, None).await;
    assert_eq!(first["running"], true);
    assert!(!first.to_string().contains("temporary FTP test password"));
    let pids = server.processes().await;
    assert!(pids.contains_key("FTP"));
    let repeated = server.put("ftp/runtime", &start, None).await;
    assert_eq!(repeated["running"], true);
    assert_eq!(pids, server.processes().await);
    let stop = json!({"running":false,"revision":saved["revision"]});
    let stopped = server.put("ftp/runtime", &stop, None).await;
    assert_eq!(stopped["running"], false);
    assert!(stopped["seq"].as_u64().unwrap() > first["seq"].as_u64().unwrap());
    assert!(server.processes().await.is_empty());
    TcpListener::bind(("127.0.0.1", port)).unwrap();
    server.child.kill().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn routing_restart_preserves_config_and_rejects_old_revisions() {
    let mut server = Server::launch().await;
    server.start_all().await;
    for name in ["BGP", "BMP"] {
        let path = name.to_lowercase();
        let config = format!("{path}/config");
        let saved = server.get(&config).await;
        let old = server.workers[name];
        signal(old, server.pid, libc::SIGKILL);
        timeout(LIMIT, async {
            while in_test_group(old, server.pid) {
                sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .unwrap();
        let latest = server.get(&config).await;
        assert_eq!(latest["config"], saved["config"]);
        assert_ne!(latest["revision"], saved["revision"]);
        assert_eq!(
            server.get(&format!("{path}/runtime")).await["running"],
            false
        );
        let stale = server
            .client
            .put(format!("{}/{config}", server.api))
            .bearer_auth(&server.token)
            .header("If-Match", saved["revision"].as_u64().unwrap())
            .json(&saved["config"])
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status(), reqwest::StatusCode::CONFLICT);
        let active = server
            .put(
                &format!("{path}/runtime"),
                &json!({"running":true,"revision":latest["revision"]}),
                None,
            )
            .await;
        assert_eq!(active["running"], true);
        server.assert_active(name).await;
        let current = server.processes().await;
        assert_ne!(current[name], old);
        for (&other, _) in server.ports.iter().filter(|(other, _)| **other != name) {
            assert_eq!(current[other], server.workers[other]);
        }
        server.workers = current;
    }
    server.child.kill().await.unwrap();
    server.assert_released().await;
}
