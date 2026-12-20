//! Real service workers, private process ownership and listener teardown.
use super::ci::{check, free_port, Server, HOST, LIMIT};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    net::{TcpListener, UdpSocket},
    time::Duration,
};
use tokio::time::{sleep, timeout};

const SERVICES: [&str; 11] = [
    "dhcp", "ntp", "radius", "hwtacacs", "snmp", "rpki", "ftp", "tftp", "syslog", "bgp", "bmp",
];

async fn workers(server: &Server) -> BTreeMap<String, u64> {
    let data = server.get("processes").await;
    let pid = data["app"]["pid"].as_u64().unwrap();
    let rows = data["processes"].as_array().unwrap();
    assert!(rows.iter().any(|row| row["pid"] == pid));
    let mut result = BTreeMap::new();
    for row in rows {
        let name = row["displayName"]
            .as_str()
            .unwrap()
            .trim_end_matches('+')
            .to_ascii_lowercase();
        if SERVICES.contains(&name.as_str()) {
            let worker = row["pid"].as_u64().unwrap();
            assert!(
                worker > 1 && worker != pid && !result.values().any(|&prev| prev == worker),
                "{row}"
            );
            assert!(result.insert(name, worker).is_none(), "{row}");
        }
    }
    result
}

fn udp_port(host: &str) -> u16 {
    UdpSocket::bind((host, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Listener {
    name: &'static str,
    port: u16,
    datagram: bool,
    v6: Option<u16>,
}
impl Listener {
    fn available(&self) -> std::io::Result<()> {
        if self.datagram {
            UdpSocket::bind((HOST, self.port))?;
        } else {
            TcpListener::bind((HOST, self.port))?;
        }
        Ok(())
    }
    async fn assert_bound(&self) {
        if !self.datagram {
            timeout(LIMIT, tokio::net::TcpStream::connect((HOST, self.port)))
                .await
                .unwrap()
                .unwrap_or_else(|e| panic!("{} listener failed: {e}", self.name));
            return;
        }
        assert_eq!(
            self.available().expect_err(self.name).kind(),
            std::io::ErrorKind::AddrInUse,
            "{}",
            self.name
        );
        if let Some(port) = self.v6 {
            assert_eq!(
                UdpSocket::bind(("::1", port)).unwrap_err().kind(),
                std::io::ErrorKind::AddrInUse
            );
        }
    }
    async fn released(&self) {
        timeout(LIMIT, async {
            while self.available().is_err()
                || self
                    .v6
                    .is_some_and(|port| UdpSocket::bind(("::1", port)).is_err())
            {
                sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{} listener remained active", self.name));
    }
}

async fn transition(server: &Server, name: &str, running: bool) -> Value {
    let cfg = server.get(&format!("{name}/config")).await;
    let mut body = json!({"running":running,"revision":cfg["revision"]});
    if name == "ftp" && running {
        body["user"] = json!({"username":"test","password":"test-ftp-secret","rootDir":server.get("status").await["transferRoot"]});
    }
    let state = check(server.put(&format!("{name}/runtime"), body), 200).await;
    assert_eq!(state["running"], running, "{name}: {state}");
    assert_eq!(
        server.get(&format!("{name}/runtime")).await["running"],
        running,
        "{name}"
    );
    state
}

async fn start(server: &Server, name: &'static str) -> Listener {
    let datagram = matches!(name, "dhcp" | "ntp" | "radius" | "snmp" | "tftp" | "syslog");
    let port = if datagram {
        udp_port(HOST)
    } else {
        free_port()
    };
    let occupied = (name == "dhcp").then(|| UdpSocket::bind(("::1", 0)).unwrap());
    let v6 = occupied.as_ref().map(|s| s.local_addr().unwrap().port());
    let config = match name {
        "dhcp" => {
            json!({"serverPort":port,"serverIp":"192.0.2.1","gateway":"192.0.2.1","poolStart":"192.0.2.100","poolEnd":"192.0.2.110",
            "v6":{"serverPort":v6,"poolStart":"2001:db8::100","poolEnd":"2001:db8::110"}})
        }
        "radius" => {
            json!({"bindAddress":HOST,"authPort":port,"enableAccounting":false,"enableDynamicAuth":false,"enableIpv6":false,"sharedSecret":"test-aaa-secret"})
        }
        "hwtacacs" => {
            json!({"bindAddress":HOST,"port":port,"enableIpv6":false,"sharedSecret":"test-aaa-secret"})
        }
        "snmp" => {
            json!({"port":port,"supportedVersions":["v2c"],"community":"public","maxTrapHistory":10})
        }
        "rpki" => json!({"port":port,"maxProtocolVersion":2}),
        "tftp" => json!({"port":port,"rootDir":server.get("status").await["transferRoot"]}),
        "syslog" => json!({"port":port,"enableUdp":true,"enableTcp":false}),
        "bgp" => {
            json!({"port":port,"listenIp":HOST,"localAs":64512,"routerId":"192.0.2.1","addressFamily":[1]})
        }
        "bmp" => json!({"port":port,"threadCount":1,"authType":"none"}),
        "ntp" | "ftp" => json!({"port":port}),
        _ => unreachable!(),
    };
    let saved = server.config(name, config).await;
    assert!(!saved.to_string().contains("test-aaa-secret"));
    let state = transition(server, name, true).await;
    if name == "dhcp" {
        assert_eq!(state["v6Running"], false, "{state}");
        assert!(state["v6Error"].is_string());
        assert_eq!(server.get("dhcp/leases").await, json!([]));
        let pid = workers(server).await["dhcp"];
        assert_eq!(
            UdpSocket::bind((HOST, port)).unwrap_err().kind(),
            std::io::ErrorKind::AddrInUse
        );
        assert_eq!(workers(server).await["dhcp"], pid);
        transition(server, name, false).await;
        drop(occupied);
        let active = transition(server, name, true).await;
        assert_eq!(active["v6Running"], true, "{active}");
        assert_eq!(active["v6ServerPort"], v6.unwrap());
        assert_eq!(server.get("dhcp/leases").await, json!([]));
    } else if name == "snmp" {
        assert_eq!(state["trapRunning"], false);
        let active = check(
            server.put(
                "snmp/trap/runtime",
                json!({"running":true,"revision":saved["revision"]}),
            ),
            200,
        )
        .await;
        assert_eq!(active["trapRunning"], true);
    }
    let listener = Listener {
        name,
        port,
        datagram,
        v6,
    };
    listener.assert_bound().await;
    listener
}

#[tokio::test]
async fn protocol_service_process_smoke() {
    let server = Server::launch().await;
    assert!(workers(&server).await.is_empty());
    for name in SERVICES {
        let listener = start(&server, name).await;
        let pids = workers(&server).await;
        assert_eq!(pids.len(), 1, "{name}: {pids:?}");
        assert!(pids.contains_key(name));
        transition(&server, name, false).await;
        listener.released().await;
        assert!(workers(&server).await.is_empty(), "{name}");
    }
    server.shutdown().await;
}

#[tokio::test]
async fn system_protocol_process_shutdown() {
    let server = Server::launch().await;
    let mut listeners = Vec::new();
    let mut pids = BTreeMap::new();
    for name in SERVICES {
        listeners.push(start(&server, name).await);
        let active = workers(&server).await;
        pids.insert(name.to_owned(), active[name]);
        assert_eq!(pids, active);
    }
    for socket in &listeners {
        socket.assert_bound().await;
    }
    server.shutdown().await;
    for socket in &listeners {
        socket.released().await;
    }
}

#[tokio::test]
async fn tcp_md5_apps() {
    const PROFILES: &str = "bmp/config/TcpMd5Settings";
    const KEY: &str = "settings-owned-md5-secret";
    const ID: &str = "md5-router-a";
    let server = Server::launch().await;
    let supported = server.get("status").await["tcpAuthentication"] == true;
    assert_eq!(supported, cfg!(target_os = "linux"));
    let before = server.get(PROFILES).await;
    let response = server
        .put(
            PROFILES,
            json!({"profiles":[{"id":ID,"peer":"192.0.2.1","name":"Router A","key":KEY}]}),
        )
        .header("If-Match", before["revision"].to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), if supported { 200 } else { 400 });
    assert!(!response.text().await.unwrap().contains(KEY));
    let saved = server.get(PROFILES).await;
    assert!(!saved.to_string().contains(KEY));
    if supported {
        assert_eq!(saved["config"]["profiles"][0]["hasSavedKey"], true);
        assert!(saved["config"]["profiles"][0].get("key").is_none());
    } else {
        assert_eq!(saved, before);
    }
    for name in ["bmp", "rpki"] {
        let path = format!("{name}/config");
        let template = |mode: &str, id: &str| {
            json!({"authType":mode,"tcpMd5ProfileIds":[id],"tcpMd5ProfileId":id,
            "tcpMd5Profiles":[{"key":"renderer-injected"}],"tcpMd5":{"key":"renderer-injected"}})
        };
        let mut config = template("none", ID);
        if supported {
            config = template("tcp-md5", ID);
        }
        let result = server.config(name, config).await;
        let current = server.get(&path).await;
        for response in [&result, &current] {
            assert!(!response.to_string().contains(KEY));
            assert!(!response.to_string().contains("renderer-injected"));
        }
        if name == "bmp" {
            assert_eq!(
                current["config"]["tcpMd5ProfileIds"],
                if supported { json!([ID]) } else { json!([]) }
            );
        } else {
            assert_eq!(
                current["config"]["tcpMd5ProfileId"],
                if supported { ID } else { "" }
            );
        }
        check(
            server
                .put(&path, template("tcp-md5", "missing"))
                .header("If-Match", current["revision"].to_string()),
            400,
        )
        .await;
        assert_eq!(server.get(&path).await, current);
    }
    if supported {
        let profiles = server.get(PROFILES).await;
        assert_eq!(
            profiles["config"]["profiles"][0]["usedBy"],
            json!(["BMP", "RPKI"])
        );
        assert!(!profiles.to_string().contains(KEY));
        check(
            server
                .put(PROFILES, json!({"profiles":[]}))
                .header("If-Match", profiles["revision"].to_string()),
            400,
        )
        .await;
        assert_eq!(server.get(PROFILES).await, profiles);
    }
    server.shutdown().await;
}
