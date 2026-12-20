//! A separately launched Rust mock, with a pinned fixture host key. All operations
//! below use the SSH NETCONF subsystem through a real loopback connection.
use roxmltree::Document;
use russh::{
    client,
    keys::{decode_secret_key, HashAlg, PublicKeyOrCertificate},
    ChannelMsg, ChannelStream,
};
use std::{collections::VecDeque, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    time::timeout,
};

const LAB: &str = env!("CARGO_BIN_EXE_netnexus-lab");
const HOST: &str = "127.0.0.1";
const WAIT: Duration = Duration::from_secs(10);
const BASE: &str = "urn:ietf:params:xml:ns:netconf:base:1.0";
const MODEL: &str = "urn:netnexus:params:xml:ns:yang:mock-device";
const MONITOR: &str = "urn:ietf:params:xml:ns:yang:ietf-netconf-monitoring";
const LIBRARY: &str = "urn:ietf:params:xml:ns:yang:ietf-yang-library";
const SN: &str = "urn:ietf:params:xml:ns:yang:ietf-subscribed-notifications";
const PUSH: &str = "urn:ietf:params:xml:ns:yang:ietf-yang-push";
const DS: &str = "urn:ietf:params:xml:ns:yang:ietf-datastores";
const LEGACY: &str =
    r#"<create-subscription xmlns="urn:ietf:params:xml:ns:netconf:notification:1.0"/>"#;
const DELIMITER: &[u8] = b"]]>]]>";

struct Pin(String);
impl client::Handler for Pin {
    type Error = russh::Error;
    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(key.public_key().fingerprint(HashAlg::Sha256).to_string() == self.0)
    }
}

struct Mock {
    child: Child,
    port: u16,
    fingerprint: String,
}
impl Mock {
    async fn new() -> Self {
        Self::with_key(None).await
    }

    async fn with_key(key: Option<&std::path::Path>) -> Self {
        let mut cmd = Command::new(LAB);
        cmd.args([
            "netconf",
            "--host",
            HOST,
            "--port",
            "0",
            "--username",
            "netconf",
            "--password",
            "netconf",
        ])
        .env_remove("NETCONF_MOCK_HOST_KEY");
        if let Some(key) = key {
            cmd.arg("--host-key").arg(key);
        }
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        timeout(WAIT, output.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        assert!(line.starts_with("[NETCONF Mock] ready "), "{line}");
        let port = line
            .split_whitespace()
            .find_map(|s| s.strip_prefix("port="))
            .unwrap()
            .parse()
            .unwrap();
        assert_ne!(port, 0);
        let fixture = include_str!("../../../../scripts/fixtures/netconfMockHostKey.pem");
        let other = key.map(|path| std::fs::read_to_string(path).unwrap());
        let fingerprint = decode_secret_key(other.as_deref().unwrap_or(fixture), None)
            .unwrap()
            .public_key()
            .fingerprint(HashAlg::Sha256)
            .to_string();
        assert!(line.contains(&fingerprint));
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut output, &mut tokio::io::sink()).await;
        });
        Self {
            child,
            port,
            fingerprint,
        }
    }
    async fn ssh(&self, pin: &str) -> Result<client::Handle<Pin>, russh::Error> {
        timeout(
            WAIT,
            client::connect(
                Arc::new(client::Config::default()),
                (HOST, self.port),
                Pin(pin.into()),
            ),
        )
        .await
        .unwrap()
    }
    async fn session(&self, chunked: bool) -> Peer {
        let mut ssh = self.ssh(&self.fingerprint).await.unwrap();
        assert!(ssh
            .authenticate_password("netconf", "netconf")
            .await
            .unwrap()
            .success());
        let mut channel = ssh.channel_open_session().await.unwrap();
        channel.request_subsystem(true, "netconf").await.unwrap();
        assert!(matches!(
            timeout(WAIT, channel.wait()).await.unwrap(),
            Some(ChannelMsg::Success)
        ));
        let mut peer = Peer {
            _ssh: ssh,
            stream: BufReader::new(channel.into_stream()),
            chunked: false,
            id: 0,
            hello: String::new(),
            pending: VecDeque::new(),
        };
        let version = if chunked { "1.1" } else { "1.0" };
        let hello = format!(
            r#"<hello xmlns="{BASE}"><capabilities><capability>urn:ietf:params:netconf:base:{version}</capability></capabilities></hello>]]>]]>"#
        );
        peer.stream.write_all(hello.as_bytes()).await.unwrap();
        peer.hello = peer.read().await;
        assert!(peer.hello.contains("urn:ietf:params:netconf:base:1.0"));
        assert!(peer.hello.contains("urn:ietf:params:netconf:base:1.1"));
        peer.chunked = chunked;
        peer
    }
    async fn close(mut self) {
        self.child.kill().await.unwrap();
    }
}

fn element(xml: &str, field: &str) -> String {
    Document::parse(xml)
        .unwrap()
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == field)
        .and_then(|n| n.text())
        .unwrap_or_default()
        .to_string()
}

struct Peer {
    _ssh: client::Handle<Pin>,
    stream: BufReader<ChannelStream<client::Msg>>,
    chunked: bool,
    id: u32,
    hello: String,
    pending: VecDeque<String>,
}

impl Peer {
    fn session_id(&self) -> String {
        element(&self.hello, "session-id")
    }
    async fn read(&mut self) -> String {
        timeout(WAIT, async {
            let mut data = vec![];
            if self.chunked {
                loop {
                    let mut header = String::new();
                    self.stream.read_line(&mut header).await.unwrap();
                    assert_eq!(header, "\n");
                    header.clear();
                    self.stream.read_line(&mut header).await.unwrap();
                    if header == "##\n" {
                        break;
                    }
                    let length = header
                        .trim()
                        .strip_prefix('#')
                        .unwrap()
                        .parse::<usize>()
                        .unwrap();
                    assert!((1..=8 * 1024 * 1024).contains(&length));
                    let offset = data.len();
                    data.resize(offset + length, 0);
                    self.stream.read_exact(&mut data[offset..]).await.unwrap();
                }
            } else {
                while !data.ends_with(DELIMITER) {
                    assert_ne!(self.stream.read_until(b'>', &mut data).await.unwrap(), 0);
                    assert!(data.len() <= 8 * 1024 * 1024);
                }
                data.truncate(data.len() - DELIMITER.len());
            }
            let xml = String::from_utf8(data).unwrap();
            Document::parse(&xml).unwrap();
            xml
        })
        .await
        .unwrap()
    }

    fn envelope(&mut self, op: &str) -> String {
        self.id += 1;
        format!(r#"<rpc xmlns="{BASE}" message-id="{}">{op}</rpc>"#, self.id)
    }

    fn encode(&self, xml: &str, width: usize) -> Vec<u8> {
        if !self.chunked {
            return [xml.as_bytes(), DELIMITER].concat();
        }
        let mut data = vec![];
        for chunk in xml.as_bytes().chunks(width) {
            data.extend(format!("\n#{}\n", chunk.len()).as_bytes());
            data.extend(chunk);
        }
        data.extend(b"\n##\n");
        data
    }

    async fn raw(&mut self, xml: &str) -> String {
        self.stream
            .write_all(&self.encode(xml, 65536))
            .await
            .unwrap();
        loop {
            let reply = self.read().await;
            if reply.contains("<notification ") {
                self.pending.push_back(reply);
            } else {
                return reply;
            }
        }
    }

    async fn rpc(&mut self, op: &str) -> String {
        let xml = self.envelope(op);
        let reply = self.raw(&xml).await;
        let doc = Document::parse(&reply).unwrap();
        let root = doc.root_element();
        assert_eq!(root.tag_name().name(), "rpc-reply");
        assert_eq!(root.attribute("message-id").unwrap(), self.id.to_string());
        reply
    }

    async fn ok(&mut self, op: &str) {
        let result = self.rpc(op).await;
        assert!(result.contains("<ok/>"), "{result}");
    }
    async fn error(&mut self, op: &str, tag: &str) -> String {
        let result = self.rpc(op).await;
        assert_eq!(element(&result, "error-tag"), tag, "{result}");
        result
    }
    async fn notification(&mut self, name: &str) -> String {
        timeout(WAIT, async {
            loop {
                if let Some(index) = self.pending.iter().position(|v| v.contains(name)) {
                    return self.pending.remove(index).unwrap();
                }
                let data = self.read().await;
                assert!(data.contains("<notification "), "{data}");
                assert!(!element(&data, "eventTime").is_empty());
                self.pending.push_back(data);
            }
        })
        .await
        .unwrap()
    }
    async fn get(&mut self, filter: &str) -> String {
        self.rpc(&format!(
            "<get><filter type=\"subtree\">{filter}</filter></get>"
        ))
        .await
    }
    async fn config(&mut self, source: &str) -> String {
        self.rpc(&format!(
            "<get-config><source><{source}/></source></get-config>"
        ))
        .await
    }
    async fn edit(&mut self, target: &str, value: &str) {
        self.ok(&format!(r#"<edit-config><target><{target}/></target><config><system xmlns="{MODEL}"><hostname>{value}</hostname></system></config></edit-config>"#)).await;
    }
    async fn schema(&mut self, name: &str, version: &str) -> String {
        let reply=self.rpc(&format!(r#"<get-schema xmlns="{MONITOR}"><identifier>{name}</identifier><version>{version}</version><format>yang</format></get-schema>"#)).await;
        let source = element(&reply, "data");
        assert!(
            source.contains(&format!("module {name}")),
            "{name}: {reply}"
        );
        source
    }
    async fn subscribe(&mut self, body: &str) -> String {
        let result = self.rpc(&subscription(body)).await;
        let id = element(&result, "id");
        assert!(id.parse::<u32>().unwrap_or_default() > 0, "{result}");
        id
    }
}
fn subscription(body: &str) -> String {
    format!(
        r#"<establish-subscription xmlns="{SN}" xmlns:yp="{PUSH}" xmlns:ds="{DS}">{body}</establish-subscription>"#
    )
}
fn command(action: &str, id: &str) -> String {
    let namespace = if action == "resync" { PUSH } else { SN };
    format!(r#"<{action}-subscription xmlns="{namespace}"><id>{id}</id></{action}-subscription>"#)
}

#[tokio::test]
async fn yang_netconf_mock_server() {
    let rejected = Command::new(LAB)
        .args(["netconf", "--host", "0.0.0.0", "--port", "0"])
        .output()
        .await
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("--allow-remote"));
    let mock = Mock::new().await;
    let mut failed = mock.ssh(&mock.fingerprint).await.unwrap();
    assert!(!failed
        .authenticate_password("netconf", "wrong-password")
        .await
        .unwrap()
        .success());
    let mut primary = mock.session(true).await;
    let mut other = mock.session(false).await;
    assert_ne!(primary.session_id(), other.session_id());
    let device = primary.schema("netnexus-mock-device", "2026-07-18").await;
    assert!(device.contains("import netnexus-mock-types"));
    primary.schema("netnexus-mock-types", "2026-07-18").await;
    primary.schema("netnexus-mock-invalid", "2026-07-18").await;
    assert_eq!(
        element(&primary.config("running").await, "hostname"),
        "netnexus-mock"
    );
    primary.edit("candidate", "candidate-committed").await;
    assert_eq!(
        element(&primary.config("candidate").await, "hostname"),
        "candidate-committed"
    );
    assert_eq!(
        element(&other.config("running").await, "hostname"),
        "netnexus-mock"
    );
    primary
        .ok("<validate><source><candidate/></source></validate>")
        .await;
    primary.ok("<commit/>").await;
    assert_eq!(
        element(&other.config("running").await, "hostname"),
        "candidate-committed"
    );
    primary.edit("candidate", "discard-this").await;
    primary.ok("<discard-changes/>").await;
    assert_eq!(
        element(&primary.config("candidate").await, "hostname"),
        "candidate-committed"
    );
    primary
        .ok("<copy-config><target><startup/></target><source><running/></source></copy-config>")
        .await;
    assert_eq!(
        element(&primary.config("startup").await, "hostname"),
        "candidate-committed"
    );
    primary
        .ok("<delete-config><target><startup/></target></delete-config>")
        .await;
    primary
        .error(
            "<delete-config><target><running/></target></delete-config>",
            "operation-not-supported",
        )
        .await;
    let reboot = primary
        .rpc(&format!(
            r#"<reboot xmlns="{MODEL}"><delay>3</delay></reboot>"#
        ))
        .await;
    assert_eq!(element(&reboot, "reboot-count"), "1");
    assert_eq!(element(&reboot, "delay"), "3");
    primary
        .ok("<lock><target><candidate/></target></lock>")
        .await;
    other
        .error("<lock><target><candidate/></target></lock>", "lock-denied")
        .await;
    other
        .error(
            "<unlock><target><candidate/></target></unlock>",
            "lock-denied",
        )
        .await;
    primary
        .ok("<unlock><target><candidate/></target></unlock>")
        .await;
    primary.ok("<close-session/>").await;
    other.ok("<close-session/>").await;
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_mock_modern_ssh() {
    let mock = Mock::new().await;
    let mut a = mock.session(true).await;
    let mut b = mock.session(true).await;
    let stream = a.subscribe("<stream>NETCONF</stream>").await;
    let filter = format!(
        r#"<yp:datastore>ds:operational</yp:datastore><yp:datastore-subtree-filter><state xmlns="{MODEL}"><datastore-revision/></state></yp:datastore-subtree-filter><yp:periodic><yp:period>20</yp:period></yp:periodic>"#
    );
    let periodic = a.subscribe(&filter).await;
    let update = a.notification("<push-update").await;
    assert_eq!(element(&update, "id"), periodic);
    assert!(update.contains("<datastore-revision>"));
    assert!(!update.contains("<uptime>"));
    let state = a.get(&format!(r#"<subscriptions xmlns="{SN}"/>"#)).await;
    assert_eq!(state.matches("<subscription>").count(), 2);
    assert!(state.contains(&format!("<id>{stream}</id>")));
    assert!(state.contains(&format!("<id>{periodic}</id>")));
    assert_eq!(state.matches("<encoding>encode-xml</encoding>").count(), 2);
    assert_eq!(state.matches("<receivers><receiver>").count(), 2);
    let err = a
        .error(&command("resync", &periodic), "operation-not-supported")
        .await;
    assert!(err.contains("on-change-sync-unsupported"));
    b.error(&command("delete", &periodic), "invalid-value")
        .await;
    a.ok(&command("delete", &periodic)).await;
    let filter = format!(
        r#"<yp:datastore>ds:running</yp:datastore><yp:datastore-subtree-filter><system xmlns="{MODEL}"><hostname/></system></yp:datastore-subtree-filter><yp:on-change><yp:dampening-period>10</yp:dampening-period><yp:sync-on-start>true</yp:sync-on-start></yp:on-change>"#
    );
    let id = a.subscribe(&filter).await;
    let initial = a.notification(&format!("<id>{id}</id>")).await;
    assert_eq!(element(&initial, "hostname"), "netnexus-mock");
    b.edit("running", "yang-push-change").await;
    let change = a.notification("<push-change-update").await;
    assert_eq!(element(&change, "patch-id"), "0");
    assert_eq!(element(&change, "operation"), "replace");
    assert_eq!(
        element(&change, "target"),
        "/netnexus-mock-device:system/hostname"
    );
    assert_eq!(element(&change, "hostname"), "yang-push-change");
    assert!(a
        .notification("<mock-event")
        .await
        .contains("edit-config running"));
    a.ok(&command("resync", &id)).await;
    let sync = a.notification(&format!("<id>{id}</id>")).await;
    assert_eq!(element(&sync, "hostname"), "yang-push-change");
    a.ok(&command("delete", &id)).await;
    b.ok(&command("kill", &stream)).await;
    let end = a.notification("subscription-terminated").await;
    assert_eq!(element(&end, "id"), stream);
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_host_key_change() {
    use russh::keys::ssh_key::{private::Ed25519Keypair, LineEnding, PrivateKey};
    let mock = Mock::new().await;
    let original = mock.fingerprint.clone();
    mock.session(true).await.ok("<close-session/>").await;
    mock.close().await;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("new-key");
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).unwrap();
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
    key.write_openssh_file(&path, LineEnding::LF).unwrap();
    let replacement = Mock::with_key(Some(&path)).await;
    assert_ne!(original, replacement.fingerprint);
    assert!(replacement.ssh(&original).await.is_err());
    replacement.session(true).await.ok("<close-session/>").await;
    replacement.close().await;
}

#[tokio::test]
async fn yang_netconf_client() {
    let mock = Mock::new().await;
    let mut ssh = mock.ssh(&mock.fingerprint).await.unwrap();
    assert!(ssh
        .authenticate_password("netconf", "netconf")
        .await
        .unwrap()
        .success());
    let mut invalid = ssh.channel_open_session().await.unwrap();
    invalid.request_subsystem(true, "other").await.unwrap();
    assert!(matches!(
        timeout(WAIT, invalid.wait()).await.unwrap(),
        Some(ChannelMsg::Failure)
    ));
    let mut peer = mock.session(true).await;
    peer.ok(LEGACY).await;
    assert!(peer
        .notification("subscription-ready")
        .await
        .contains("<mock-event"));
    let get = peer.envelope("<get/>");
    let invalid = peer.envelope("<unsupported-operation/>");
    let packet = [peer.encode(&get, 9), peer.encode(&invalid, 5)].concat();
    peer.stream.write_all(&packet).await.unwrap();
    let data = peer.read().await;
    let failure = peer.read().await;
    assert!(data.contains("message-id=\"2\""));
    assert!(data.contains("<data>"));
    assert!(failure.contains("message-id=\"3\""));
    assert_eq!(element(&failure, "error-tag"), "operation-not-supported");
    peer.ok("<close-session/>").await;
    assert_eq!(
        timeout(WAIT, peer.stream.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_framing() {
    let mock = Mock::new().await;
    for chunked in [true, false] {
        let mut peer = mock.session(chunked).await;
        let xml=peer.envelope(&format!(r#"<edit-config><target><running/></target><config><system xmlns="{MODEL}"><hostname>中文🙂</hostname></system></config></edit-config>"#));
        let packet = peer.encode(&xml, 7);
        for b in packet {
            peer.stream.write_all(&[b]).await.unwrap();
        }
        assert!(peer.read().await.contains("<ok/>"));
        let get = peer.envelope("<get/>");
        let config = peer.envelope("<get-config><source><running/></source></get-config>");
        peer.stream
            .write_all(&[peer.encode(&get, 7), peer.encode(&config, 7)].concat())
            .await
            .unwrap();
        for id in ["2", "3"] {
            let reply = peer.read().await;
            assert_eq!(element(&reply, "hostname"), "中文🙂");
            assert_eq!(
                Document::parse(&reply)
                    .unwrap()
                    .root_element()
                    .attribute("message-id"),
                Some(id)
            );
        }
    }
    for malformed in ["\n#01\na\n##\n", "\n##\n", "\n#8388609\n"] {
        let mut peer = mock.session(true).await;
        peer.stream.write_all(malformed.as_bytes()).await.unwrap();
        assert_eq!(
            timeout(WAIT, peer.stream.read(&mut [0]))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    }
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_framing_large_response() {
    let mock = Mock::new().await;
    let content = "x".repeat(2 * 1024 * 1024);
    for chunked in [false, true] {
        let mut peer = mock.session(chunked).await;
        let xml=peer.envelope(&format!(r#"<edit-config><target><running/></target><config><system xmlns="{MODEL}"><contact>{content}</contact></system></config></edit-config>"#));
        let frame = peer.encode(&xml, 65520);
        timeout(Duration::from_secs(30), async {
            for fragment in frame.chunks(16384) {
                peer.stream.write_all(fragment).await.unwrap();
            }
            assert!(peer.read().await.contains("<ok/>"));
            let reply = peer.config("running").await;
            assert_eq!(element(&reply, "contact"), content);
            assert!(peer.rpc("<get/>").await.contains("<state "));
        })
        .await
        .unwrap();
    }
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_rpc_validation() {
    let mock = Mock::new().await;
    let mut peer = mock.session(true).await;
    for (xml, tag) in [
        ("<rpc>", "malformed-message"),
        ("<other/>", "malformed-message"),
        ("<rpc><get/></rpc>", "missing-attribute"),
        ("<rpc message-id=\"x\"/>", "missing-element"),
    ] {
        assert_eq!(element(&peer.raw(xml).await, "error-tag"), tag);
    }
    for (op,tag) in [
        ("<get-config><source><unknown/></source></get-config>","invalid-value"),
        ("<unknown/>","operation-not-supported"),
        ("<edit-config><config/></edit-config>","missing-element"),
        ("<edit-config><config><foo/></config></edit-config>","unknown-element"),
        (
            "<edit-config><config><interfaces><interface><mtu>12</mtu></interface></interfaces></config></edit-config>",
            "missing-element",
        ),
        (
            "<edit-config><config><interfaces><interface><name>eth0</name><mtu>12</mtu></interface></interfaces></config></edit-config>",
            "invalid-value",
        ),
        (
            "<edit-config><config><interfaces><interface><name>eth0</name><enabled>yes</enabled></interface></interfaces></config></edit-config>",
            "invalid-value",
        ),
    ]{peer.error(op,tag).await;}
    peer.ok("<edit-config><target><candidate/></target><test-option>test-only</test-option><config><system><hostname>preview</hostname></system></config></edit-config>").await;
    assert_eq!(
        element(&peer.config("candidate").await, "hostname"),
        "netnexus-mock"
    );
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_subtree_filter() {
    let mock = Mock::new().await;
    let mut peer = mock.session(true).await;
    let mut other = mock.session(false).await;
    peer.edit("running", "router-a").await;
    peer.ok(&format!(
        r#"<edit-config><target><running/></target><config>
        <interfaces xmlns="{MODEL}">
            <interface><name>eth1</name><enabled>false</enabled></interface>
        </interfaces>
    </config></edit-config>"#
    ))
    .await;
    let state = peer
        .get(&format!(
            r#"<state xmlns="{MODEL}"><session-count/></state>"#
        ))
        .await;
    assert_eq!(element(&state, "session-count"), "2");
    assert!(!state.contains("<uptime>") && !state.contains("<system "));
    let wildcard = peer.get(r#"<state xmlns=""><uptime/></state>"#).await;
    assert!(!element(&wildcard, "uptime").is_empty());
    let prefixed = peer
        .get(&format!(
            r#"<m:system xmlns:m="{MODEL}"><m:hostname/></m:system>"#
        ))
        .await;
    assert_eq!(element(&prefixed, "hostname"), "router-a");
    assert!(!prefixed.contains("<location>"));
    let selected=peer.get(&format!(r#"<interfaces xmlns="{MODEL}"><interface><name>eth1</name><enabled/></interface></interfaces>"#)).await;
    assert_eq!(element(&selected, "name"), "eth1");
    assert_eq!(element(&selected, "enabled"), "false");
    assert!(!selected.contains("<mtu>") && !selected.contains("eth0"));
    let matching = peer
        .get(&format!(
            r#"<interfaces xmlns="{MODEL}"><interface><name>eth0</name></interface></interfaces>"#
        ))
        .await;
    assert_eq!(element(&matching, "mtu"), "1500");
    let combined=peer.get(&format!(r#"<system xmlns="{MODEL}"><hostname/></system><state xmlns="{MODEL}"><uptime/></state>"#)).await;
    assert_eq!(element(&combined, "hostname"), "router-a");
    assert!(!element(&combined, "uptime").is_empty());
    for filter in [
        "",
        r#"<state xmlns="urn:wrong"><uptime/></state>"#,
        &format!(
            r#"<interfaces xmlns="{MODEL}"><interface><name>missing</name><enabled/></interface></interfaces>"#
        ),
    ] {
        let data = peer.get(filter).await;
        assert!(
            data.contains("<data></data>") || data.contains("<data/>"),
            "{data}"
        );
    }
    other.ok("<close-session/>").await;
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_inventory() {
    let mock = Mock::new().await;
    let mut peer = mock.session(true).await;
    let library = peer
        .get(&format!(r#"<yang-library xmlns="{LIBRARY}"/>"#))
        .await;
    assert_eq!(element(&library, "content-id"), "netnexus-mock-1");
    assert!(library.contains("<module-set>"));
    assert!(library.contains("<import-only-module><name>netnexus-mock-types</name>"));
    assert!(library
        .contains("<module><name>netnexus-mock-device</name><revision>2026-07-18</revision>"));
    let legacy = peer
        .get(&format!(r#"<modules-state xmlns="{LIBRARY}"/>"#))
        .await;
    assert_eq!(element(&legacy, "module-set-id"), "netnexus-mock-1");
    assert!(legacy.contains("<conformance-type>import</conformance-type>"));
    let monitoring = peer
        .get(&format!(
            r#"<netconf-state xmlns="{MONITOR}"><schemas/></netconf-state>"#
        ))
        .await;
    let doc = Document::parse(&monitoring).unwrap();
    let list = doc
        .descendants()
        .filter(|n| n.has_tag_name("schema"))
        .collect::<Vec<_>>();
    assert_eq!(list.len(), 15);
    for schema in list {
        let field = |key: &str| {
            schema
                .children()
                .find(|n| n.has_tag_name(key))
                .unwrap()
                .text()
                .unwrap()
        };
        assert_eq!(field("format"), "yang");
        assert_eq!(field("location"), "NETCONF");
        let name = field("identifier");
        assert!(library.contains(&format!("<name>{name}</name>")));
        assert!(legacy.contains(&format!("<name>{name}</name>")));
        assert!(peer
            .schema(name, field("version"))
            .await
            .contains("namespace"));
    }
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_app_download() {
    let mock = Mock::new().await;
    let mut peer = mock.session(true).await;
    let device = peer.schema("netnexus-mock-device", "2026-07-18").await;
    assert!(device.contains("import netnexus-mock-types"));
    let dependency = peer.schema("netnexus-mock-types", "2026-07-18").await;
    assert!(dependency.contains("revision 2026-07-18"));
    for request in [
        "<identifier>missing-module</identifier>",
        "<identifier>netnexus-mock-device</identifier><version>1900-01-01</version>",
        "<identifier>netnexus-mock-types</identifier><format>yin</format>",
    ] {
        peer.error(
            &format!(r#"<get-schema xmlns="{MONITOR}">{request}</get-schema>"#),
            "invalid-value",
        )
        .await;
    }
    let retry = peer.schema("netnexus-mock-types", "2026-07-18").await;
    assert_eq!(retry, dependency);
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_subscription_capabilities() {
    let mock = Mock::new().await;
    let mut peer = mock.session(true).await;
    let hello = Document::parse(&peer.hello).unwrap();
    let caps = hello
        .descendants()
        .filter(|n| n.has_tag_name("capability"))
        .map(|n| n.text().unwrap())
        .collect::<Vec<_>>();
    let stream = caps.iter().find(|v| v.starts_with(SN)).unwrap();
    let push = caps.iter().find(|v| v.starts_with(PUSH)).unwrap();
    assert!(stream.contains("features=encode-xml,xpath,subtree"));
    assert!(!stream.contains("replay") && !stream.contains("on-change"));
    assert!(push.contains("features=on-change"));
    assert!(!push.contains("features=xpath"));
    for name in ["notification", "interleave", "xpath"] {
        assert!(caps
            .iter()
            .any(|cap| cap.contains(&format!(":capability:{name}:1.0"))));
    }
    let modules = peer
        .get(&format!(r#"<yang-library xmlns="{LIBRARY}"/>"#))
        .await;
    let doc = Document::parse(&modules).unwrap();
    for (name, features) in [
        (
            "ietf-subscribed-notifications",
            vec!["encode-xml", "subtree", "xpath"],
        ),
        ("ietf-yang-push", vec!["on-change"]),
    ] {
        let module = doc
            .descendants()
            .find(|n| {
                n.has_tag_name("module")
                    && n.children().any(|name_node| {
                        name_node.has_tag_name("name") && name_node.text() == Some(name)
                    })
            })
            .unwrap();
        let mut active = module
            .children()
            .filter(|n| n.has_tag_name("feature"))
            .map(|n| n.text().unwrap())
            .collect::<Vec<_>>();
        active.sort_unstable();
        assert_eq!(active, features);
        peer.schema(name, "2019-09-09").await;
    }
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_modern_backend_boundaries() {
    let mock = Mock::new().await;
    let mut peer = mock.session(true).await;
    for (body, tag, app) in [
        (
            "<stream>NETCONF</stream><replay-start-time>2026-01-01T00:00:00Z</replay-start-time>",
            "operation-not-supported",
            "ietf-subscribed-notifications:replay-unsupported",
        ),
        (
            "<stream>NETCONF</stream><dscp>10</dscp>",
            "invalid-value",
            "ietf-subscribed-notifications:dscp-unavailable",
        ),
        (
            "<stream-xpath-filter>relative/path</stream-xpath-filter><stream>NETCONF</stream>",
            "invalid-value",
            "ietf-subscribed-notifications:filter-unsupported",
        ),
        (
            "<stream>NETCONF</stream><encoding>encode-json</encoding>",
            "invalid-value",
            "ietf-subscribed-notifications:encoding-unsupported",
        ),
        (
            "<yp:datastore>ds:operational</yp:datastore><yp:periodic><yp:period>0</yp:period></yp:periodic>",
            "invalid-value",
            "ietf-yang-push:period-unsupported",
        ),
        (
            "<yp:datastore>ds:running</yp:datastore><yp:on-change><yp:excluded-change>move</yp:excluded-change></yp:on-change>",
            "operation-not-supported",
            "ietf-yang-push:cant-exclude",
        ),
    ] {
        let result = peer.error(&subscription(body), tag).await;
        assert_eq!(element(&result, "error-app-tag"), app);
    }
    for (body, tag) in [
        ("<yp:stream>NETCONF</yp:stream>","unknown-namespace"),
        ("<stream>NETCONF</stream><yp:datastore>ds:running</yp:datastore>","invalid-value"),
        ("<yp:datastore>ds:operational</yp:datastore><yp:periodic/>","missing-element"),
        (
            "<yp:datastore>ds:operational</yp:datastore><yp:on-change/><yp:periodic/>",
            "invalid-value",
        ),
        (
            "<yp:datastore>ds:operational</yp:datastore><yp:on-change><yp:sync-on-start>yes</yp:sync-on-start></yp:on-change>",
            "invalid-value",
        ),
        (
            "<yp:datastore xmlns:ds=\"urn:wrong\">ds:running</yp:datastore><yp:on-change/>",
            "invalid-value",
        ),
    ] {
        peer.error(&subscription(body), tag).await;
    }
    let zero = peer
        .subscribe(concat!(
            "<yp:datastore>ds:running</yp:datastore><yp:on-change>",
            "<yp:dampening-period>0</yp:dampening-period>",
            "<yp:sync-on-start>false</yp:sync-on-start></yp:on-change>"
        ))
        .await;
    let state = peer.get(&format!(r#"<subscriptions xmlns="{SN}"/>"#)).await;
    assert_eq!(element(&state, "dampening-period"), "0");
    assert_eq!(element(&state, "sync-on-start"), "false");
    peer.ok(&command("delete", &zero)).await;
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_modern_subscriptions() {
    let mock = Mock::new().await;
    let mut peer = mock.session(true).await;
    let mut actor = mock.session(true).await;
    let stream = peer
        .subscribe(&format!(
            r#"
        <stream-xpath-filter xmlns:ex="{MODEL}">/ex:mock-event</stream-xpath-filter>
        <stream>NETCONF</stream>"#
        ))
        .await;
    peer.error(LEGACY, "operation-not-supported").await;
    actor.edit("running", "before-modify").await;
    assert!(peer
        .notification("<mock-event")
        .await
        .contains("edit-config running"));
    let update_filter = format!(
        r#"<modify-subscription xmlns="{SN}"><id>{stream}</id><stream-subtree-filter><mock-event xmlns="{MODEL}"><message>commit candidate to running</message></mock-event></stream-subtree-filter></modify-subscription>"#
    );
    peer.ok(&update_filter).await;
    actor.edit("candidate", "new-value").await;
    actor.ok("<commit/>").await;
    assert_eq!(
        element(&peer.notification("<mock-event").await, "message"),
        "commit candidate to running"
    );
    let policy = format!(
        r#"<yp:datastore>ds:running</yp:datastore><yp:datastore-xpath-filter xmlns:m="{MODEL}">/m:system/m:hostname</yp:datastore-xpath-filter><yp:on-change/>"#
    );
    let id = peer.subscribe(&policy).await;
    let first = peer.notification("<push-update").await;
    assert_eq!(element(&first, "hostname"), "new-value");
    assert!(!first.contains("<location>"));
    let modify = |extra: &str| {
        format!(
            r#"<modify-subscription xmlns="{SN}" xmlns:yp="{PUSH}" xmlns:ds="{DS}"><id>{id}</id><yp:datastore>ds:running</yp:datastore>{extra}</modify-subscription>"#
        )
    };
    peer.ok(&modify("")).await;
    peer.ok(&command("resync", &id)).await;
    assert_eq!(element(&peer.notification("<push-update").await, "id"), id);
    peer.ok(&modify(
        "<yp:periodic><yp:period>10</yp:period></yp:periodic>",
    ))
    .await;
    let state = peer.get(&format!(r#"<subscriptions xmlns="{SN}"/>"#)).await;
    assert_eq!(element(&state, "period"), "10");
    assert!(state.contains("/m:system/m:hostname"));
    peer.error(&command("resync", &id), "operation-not-supported")
        .await;
    peer.ok(&command("delete", &id)).await;
    actor.ok(&command("kill", &stream)).await;
    assert_eq!(
        element(&peer.notification("subscription-terminated").await, "id"),
        stream
    );
    peer.ok(LEGACY).await;
    peer.error(
        &subscription("<stream>NETCONF</stream>"),
        "operation-not-supported",
    )
    .await;
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_subscription_safety() {
    let mock = Mock::new().await;
    let mut owner = mock.session(true).await;
    let mut other = mock.session(true).await;
    let active = owner.subscribe("<stream>NETCONF</stream>").await;
    for action in ["delete", "modify", "resync"] {
        let failure = other
            .error(&command(action, &active), "invalid-value")
            .await;
        assert!(element(&failure, "error-app-tag").contains("no-such-subscription"));
    }
    let state = other
        .get(&format!(r#"<subscriptions xmlns="{SN}"/>"#))
        .await;
    assert_eq!(element(&state, "id"), active);
    other.ok(&command("kill", &active)).await;
    let terminated = owner.notification("subscription-terminated").await;
    assert_eq!(element(&terminated, "id"), active);
    other
        .error(&command("kill", &active), "invalid-value")
        .await;
    let next = owner.subscribe("<stream>NETCONF</stream>").await;
    assert_ne!(next, active);
    owner.ok("<close-session/>").await;
    let state = other
        .get(&format!(r#"<subscriptions xmlns="{SN}"/>"#))
        .await;
    assert!(!state.contains(&format!("<id>{next}</id>")));
    other.error(&command("kill", &next), "invalid-value").await;
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_notification_lifecycle() {
    let mock = Mock::new().await;
    let mut owner = mock.session(true).await;
    owner
        .error("<create-subscription/>", "unknown-namespace")
        .await;
    let legacy = |body: &str| LEGACY.replace("/>", &format!(">{body}</create-subscription>"));
    for body in [
        "<stream>UNKNOWN</stream>",
        "<stopTime>2027-01-01T00:00:00Z</stopTime>",
        "<startTime>invalid</startTime>",
    ] {
        owner.error(&legacy(body), "invalid-value").await;
    }
    let now = chrono::Utc::now();
    let start = (now - chrono::Duration::seconds(3)).to_rfc3339();
    let stop = (now + chrono::Duration::seconds(1)).to_rfc3339();
    owner
        .ok(&legacy(&format!(
            "<startTime>{start}</startTime><stopTime>{stop}</stopTime>"
        )))
        .await;
    owner.error(LEGACY, "operation-failed").await;
    assert!(owner
        .notification("notificationComplete")
        .await
        .contains("<notificationComplete/>"));
    owner.ok(LEGACY).await;
    assert!(owner
        .notification("subscription-ready")
        .await
        .contains("mock-event"));
    owner.ok("<close-session/>").await;
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_notification_backend() {
    let mock = Mock::new().await;
    let mut subscriber = mock.session(true).await;
    let mut primary = mock.session(true).await;
    let filter = format!(
        r#"<filter type="subtree"><mock-event xmlns="{MODEL}"><message>edit-config running</message></mock-event></filter>"#
    );
    subscriber
        .ok(&LEGACY.replace("/>", &format!(">{filter}</create-subscription>")))
        .await;
    primary.edit("candidate", "unrelated").await;
    primary.edit("running", "live").await;
    let event = subscriber.notification("<mock-event").await;
    assert_eq!(element(&event, "message"), "edit-config running");
    assert!(!element(&event, "datastore-revision").is_empty());
    assert_eq!(
        element(&primary.config("running").await, "hostname"),
        "live"
    );
    assert!(primary.pending.is_empty());
    assert_eq!(
        element(&subscriber.config("running").await, "hostname"),
        "live"
    );
    assert!(subscriber.pending.is_empty());
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_worker() {
    let mock = Mock::new().await;
    let mut first = mock.session(true).await;
    assert!(!first.session_id().is_empty());
    let tree = first
        .get(&format!(r#"<yang-library xmlns="{LIBRARY}"/>"#))
        .await;
    assert!(tree.contains("<name>netnexus-mock-device</name>"));
    first.schema("netnexus-mock-device", "2026-07-18").await;
    first.edit("running", "worker-test").await;
    let mut rejected = mock.ssh(&mock.fingerprint).await.unwrap();
    assert!(!rejected
        .authenticate_password("netconf", "wrong")
        .await
        .unwrap()
        .success());
    assert_eq!(
        element(&first.config("running").await, "hostname"),
        "worker-test"
    );
    let id = first.session_id();
    first.ok("<close-session/>").await;
    let mut next = mock.session(true).await;
    assert_ne!(next.session_id(), id);
    let after = next
        .raw(&format!(
            r#"<rpc xmlns="{BASE}" message-id="42"><get/></rpc>"#
        ))
        .await;
    assert!(after.contains("message-id=\"42\""));
    assert_eq!(element(&after, "hostname"), "worker-test");
    mock.close().await;
}

#[tokio::test]
async fn yang_netconf_large_response() {
    let mock = Mock::new().await;
    let mut peer = mock.session(true).await;
    let body = 288 * 1024;
    let marker = "MIDDLE-MUST-NOT-REACH-RENDERER";
    let content = format!(
        "{}{marker}{}",
        "A".repeat(body * 7 / 10),
        "Z".repeat(body * 3 / 10)
    );
    let op = format!(
        r#"<edit-config><target><candidate/></target><config><system xmlns="{MODEL}"><contact>{content}</contact></system></config></edit-config>"#
    );
    peer.ok(&op).await;
    let result = peer.config("candidate").await;
    assert!(result.len() > 256 * 1024);
    assert_eq!(element(&result, "contact"), content);
    assert!(!peer.config("running").await.contains(marker));
    peer.ok("<discard-changes/>").await;
    assert!(!peer.config("candidate").await.contains(marker));
    mock.close().await;
}

#[tokio::test]
async fn yang_browser_mock_flow() {
    let mock = Mock::new().await;
    let mut peer = mock.session(true).await;
    let source = peer.schema("ietf-interfaces", "2018-02-20").await;
    assert!(source.contains("container interfaces"));
    assert!(peer.rpc("<get></get>").await.contains("<interfaces "));
    peer.ok(LEGACY).await;
    peer.notification("subscription-ready").await;
    let filter = format!(
        r#"<interfaces xmlns="{MODEL}"><interface><name>eth0</name><packets/></interface></interfaces>"#
    );
    let reply = peer.get(&filter).await;
    assert_eq!(element(&reply, "name"), "eth0");
    assert_eq!(element(&reply, "packets"), "2500");
    assert!(!reply.contains("<enabled>") && !reply.contains("<system "));
    let config=peer.rpc(&format!("<get-config><source><running/></source><filter type=\"subtree\">{filter}</filter></get-config>")).await;
    assert!(!config.contains("<packets>"));
    peer.edit("candidate", "netnexus-e2e").await;
    peer.ok("<commit/>").await;
    let xml = format!(
        r#"<nc:rpc xmlns:nc="{BASE}" message-id="42">
        <nc:get><nc:filter type="subtree">
            <system xmlns="{MODEL}"><hostname/></system>
        </nc:filter></nc:get>
    </nc:rpc>"#
    );
    let raw = peer.raw(&xml).await;
    assert!(raw.contains("message-id=\"42\""));
    assert_eq!(element(&raw, "hostname"), "netnexus-e2e");
    assert!(!raw.contains("<interfaces "));
    mock.close().await;
}
