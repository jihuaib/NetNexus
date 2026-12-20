//! Independent NETCONF development peer. All connections share the same
//! datastores. A NETCONF session and its subscriptions belong to one SSH channel.
mod datastore;
mod filter;
mod framing;
mod ssh;
mod subscriptions;

use anyhow::{bail, ensure, Context, Result};
use chrono::{SecondsFormat, Utc};
use datastore::Store;
use roxmltree::{Document, Node};
use serde_json::{json, Value};
use std::{collections::BTreeMap, env, fmt, time::Instant};
use subscriptions::Subscriptions;
use tokio::sync::mpsc;

const BASE: &str = "urn:ietf:params:xml:ns:netconf:base:1.0";
const MOCK: &str = "urn:netnexus:params:xml:ns:yang:mock-device";
const SN: &str = "urn:ietf:params:xml:ns:yang:ietf-subscribed-notifications";
const PUSH: &str = "urn:ietf:params:xml:ns:yang:ietf-yang-push";
const NOTIFICATION: &str = "urn:ietf:params:xml:ns:netconf:notification:1.0";
const FIRST_SESSION: u32 = 1001;

#[derive(Debug)]
struct RpcError {
    tag: String,
    message: String,
    kind: &'static str,
    info: String,
    app_tag: String,
}
type RpcResult<T> = std::result::Result<T, RpcError>;
impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for RpcError {}
impl RpcError {
    fn new(tag: &str, message: impl Into<String>) -> Self {
        Self {
            tag: tag.into(),
            message: message.into(),
            kind: "application",
            info: String::new(),
            app_tag: String::new(),
        }
    }
    fn protocol(mut self) -> Self {
        self.kind = "protocol";
        self
    }
    fn info(mut self, xml: impl Into<String>) -> Self {
        self.info = xml.into();
        self
    }
    fn app_tag(mut self, tag: &str) -> Self {
        self.app_tag = tag.into();
        self
    }
    fn xml(&self) -> String {
        let mut app = String::new();
        let mut info = String::new();
        if !self.app_tag.is_empty() {
            app = format!("<error-app-tag>{}</error-app-tag>", escape(&self.app_tag));
        }
        if !self.info.is_empty() {
            info = format!("<error-info>{}</error-info>", self.info);
        }
        format!(
            r#"<rpc-error><error-type>{}</error-type><error-tag>{}</error-tag><error-severity>error</error-severity>{app}<error-message xml:lang="en">{}</error-message>{info}</rpc-error>"#,
            self.kind,
            escape(&self.tag),
            escape(&self.message)
        )
    }
}

fn child<'a, 'b>(node: Node<'a, 'b>, name: &str) -> Option<Node<'a, 'b>> {
    node.children()
        .find(|n| n.is_element() && n.tag_name().name() == name)
}
fn text<'a>(node: Node<'a, '_>, name: &str) -> &'a str {
    child(node, name)
        .and_then(|n| n.text())
        .unwrap_or("")
        .trim()
}
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
fn log(quiet: bool, event: &str, data: Value) {
    if quiet {
        return;
    }
    let mut line = format!("[NETCONF Mock] {event}");
    if let Some(props) = data.as_object() {
        for (k, v) in props {
            line.push_str(&format!(" {k}={v}"));
        }
    }
    println!("{line}");
}

struct Options {
    host: String,
    port: u16,
    username: String,
    password: String,
    host_key: String,
    quiet: bool,
}

pub fn run(args: &[String]) -> Result<()> {
    if args
        .iter()
        .any(|arg| matches!(arg.as_str(), "--help" | "-h"))
    {
        print!("{}", include_str!("../help/netconf.txt"));
        return Ok(());
    }
    start(args).context("Unable to start NETCONF mock")
}
fn start(args: &[String]) -> Result<()> {
    let setting = |name: &str, default: &str| {
        env::var(format!("NETCONF_MOCK_{name}"))
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| default.into())
    };
    let mut opt = Options {
        host: setting("HOST", "127.0.0.1"),
        port: 0,
        username: setting("USERNAME", "netconf"),
        password: setting("PASSWORD", "netconf"),
        host_key: setting("HOST_KEY", ""),
        quiet: false,
    };
    let mut port = setting("PORT", "8830");
    let mut remote = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--quiet" => {
                opt.quiet = true;
                continue;
            }
            "--allow-remote" => {
                remote = true;
                continue;
            }
            _ => {}
        }
        let (name, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(n, v)| (n, Some(v)));
        let value = match name {
            "--host" => &mut opt.host,
            "--username" => &mut opt.username,
            "--password" => &mut opt.password,
            "--port" => &mut port,
            "--host-key" => &mut opt.host_key,
            _ => bail!("Unknown argument: {arg}"),
        };
        *value = inline
            .or_else(|| args.next().map(String::as_str))
            .with_context(|| format!("{name} requires a value"))?
            .into();
    }
    opt.port = port
        .trim()
        .parse()
        .context("NETCONF mock port must be an integer between 0 and 65535")?;
    opt.host = opt.host.trim().to_string();
    opt.username = opt.username.trim().to_string();
    ensure!(!opt.host.is_empty(), "NETCONF mock host is required");
    ensure!(
        !opt.username.is_empty(),
        "NETCONF mock username is required"
    );
    ensure!(
        !opt.password.is_empty(),
        "NETCONF mock password is required"
    );
    ensure!(
        remote
            || matches!(
                opt.host.to_lowercase().as_str(),
                "127.0.0.1" | "::1" | "localhost"
            ),
        "Refusing a non-loopback listen address without --allow-remote"
    );
    crate::transfer_utils::run(ssh::serve(opt))
}

struct Peer {
    version: Option<&'static str>,
    sender: mpsc::Sender<Vec<u8>>,
}
struct Device {
    profile: Value,
    quiet: bool,
    next_session: u32,
    peers: BTreeMap<u32, Peer>,
    store: Store,
    subscriptions: Subscriptions,
}
impl Device {
    fn new(opt: &Options, fingerprint: &str) -> Self {
        let mut subscriptions = Subscriptions::default();
        subscriptions.username = opt.username.clone();
        subscriptions.quiet = opt.quiet;
        let mut profile = json!({"host":opt.host,"port":opt.port,"username":opt.username,"fingerprint":fingerprint});
        log(opt.quiet, "ready", profile.clone());
        profile["startedAt"] = json!(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true));
        profile["running"] = json!(true);
        Self {
            profile,
            quiet: opt.quiet,
            next_session: FIRST_SESSION,
            peers: BTreeMap::new(),
            store: Store::default(),
            subscriptions,
        }
    }
    fn status(&self) -> Value {
        let mut profile = self.profile.clone();
        profile["revision"] = json!(self.store.revision);
        profile["lastOperation"] = json!(self.store.last_operation);
        profile["locks"] = json!(self.store.locks);
        profile["sessions"] = Value::Array(
            self.peers
                .iter()
                .map(|(&sid, peer)| {
                    let mut state = self.subscriptions.status(sid);
                    state["sessionId"] = json!(sid.to_string());
                    state["baseVersion"] = json!(peer.version);
                    state
                })
                .collect(),
        );
        profile
    }
    fn connect(&mut self, sender: mpsc::Sender<Vec<u8>>) -> u32 {
        let sid = self.next_session;
        self.next_session += 1;
        self.peers.insert(
            sid,
            Peer {
                sender,
                version: None,
            },
        );
        self.store.session_count = self.peers.len();
        log(
            self.quiet,
            "subsystem-open",
            json!({"sessionId":sid.to_string(),"name":"netconf"}),
        );
        sid
    }
    fn close(&mut self, sid: u32) {
        if self.peers.remove(&sid).is_some() {
            self.store.session_count = self.peers.len();
            self.subscriptions.disconnect(sid);
            self.store.disconnect(sid);
            log(
                self.quiet,
                "session-close",
                json!({"sessionId":sid.to_string()}),
            );
        }
    }
    fn send(&mut self, sid: u32, xml: &str) {
        if let Some(peer) = self.peers.get(&sid) {
            let bytes = framing::frame(xml, peer.version.unwrap_or("1.0"));
            // Do not let one stalled SSH connection block other sessions.
            if peer.sender.try_send(bytes).is_err() {
                self.close(sid);
            }
        }
    }
    fn tick(&mut self) {
        for (sid, xml) in self.subscriptions.tick(&self.store) {
            self.send(sid, &xml);
        }
    }
    fn hello(&mut self, sid: u32, version: &'static str) {
        let capabilities = datastore::capabilities()
            .iter()
            .map(|c| format!("<capability>{}</capability>", escape(c)))
            .collect::<String>();
        self.send(sid,&format!(r#"<hello xmlns="{BASE}"><capabilities>{capabilities}</capabilities><session-id>{sid}</session-id></hello>"#));
        if let Some(peer) = self.peers.get_mut(&sid) {
            peer.version = Some(version);
        }
        log(
            self.quiet,
            "session-ready",
            json!({"sessionId":sid.to_string(),"baseVersion":version}),
        );
    }
    fn rpc(&mut self, sid: u32, xml: &str) {
        let start = Instant::now();
        let mut id = String::from("0");
        let mut op_name = String::from("unknown");
        let mut close = None;
        let result = (|| -> RpcResult<String> {
            let document = Document::parse(xml)
                .map_err(|e| RpcError::new("malformed-message", e.to_string()))?;
            let root = document.root_element();
            if root.tag_name().name() != "rpc" {
                return Err(RpcError::new(
                    "malformed-message",
                    "expected an rpc envelope",
                ));
            }
            id = root.attribute("message-id").unwrap_or_default().to_string();
            if id.is_empty() {
                return Err(
                    RpcError::new("missing-attribute", "rpc message-id is required").protocol(),
                );
            }
            let op = root
                .first_element_child()
                .ok_or_else(|| RpcError::new("missing-element", "rpc contains no operation"))?;
            op_name = op.tag_name().name().to_owned();
            match op_name.as_str() {
                "close-session" => {
                    close = Some(sid);
                    Ok("<ok/>".into())
                }
                "kill-session" => {
                    let target = text(op, "session-id");
                    let session = target
                        .parse()
                        .ok()
                        .filter(|n| self.peers.contains_key(n))
                        .ok_or_else(|| {
                            RpcError::new(
                                "invalid-value",
                                format!("session does not exist: {target}"),
                            )
                        })?;
                    if session == sid {
                        return Err(RpcError::new(
                            "invalid-value",
                            "a session cannot kill itself",
                        ));
                    }
                    close = Some(session);
                    Ok("<ok/>".into())
                }
                "create-subscription"
                | "establish-subscription"
                | "modify-subscription"
                | "delete-subscription"
                | "kill-subscription"
                | "resync-subscription" => self.subscriptions.rpc(sid, op, &self.store),
                "get" | "get-config" | "edit-config" | "copy-config" | "delete-config" | "lock"
                | "unlock" | "validate" | "commit" | "discard-changes" | "get-schema"
                | "reboot" => {
                    let revision = self.store.revision;
                    let sub_xml = if op_name == "get" {
                        self.subscriptions.xml()
                    } else {
                        String::new()
                    };
                    let body = self.store.rpc(sid, op, &sub_xml)?;
                    if self.store.revision != revision {
                        log(
                            self.quiet,
                            "state-change",
                            json!({"operation":self.store.last_operation,"revision":self.store.revision}),
                        );
                        self.subscriptions
                            .notify(&self.store.last_operation, &self.store, true);
                    }
                    Ok(body)
                }
                _ => Err(RpcError::new(
                    "operation-not-supported",
                    format!("operation is not supported by the mock device: {op_name}"),
                )
                .protocol()),
            }
        })();
        let mut data = json!({"sessionId":sid.to_string(),"messageId":id,"operation":op_name});
        let body = match result {
            Ok(body) => {
                data["durationMs"] = json!(start.elapsed().as_millis());
                data["revision"] = json!(self.store.revision);
                log(self.quiet, "rpc", data);
                body
            }
            Err(e) => {
                data["tag"] = json!(e.tag);
                data["message"] = json!(e.message);
                log(self.quiet, "rpc-error", data);
                e.xml()
            }
        };
        self.send(
            sid,
            &format!(
                r#"<rpc-reply xmlns="{BASE}" message-id="{}">{body}</rpc-reply>"#,
                escape(&id)
            ),
        );
        if let Some(target) = close {
            self.close(target);
        }
        self.tick();
    }
    fn command(&mut self, line: &str) -> RpcResult<bool> {
        let args = line.split_whitespace().collect::<Vec<_>>();
        match args.as_slice(){
            []=>{},
            ["/quit"|"/exit"]=>return Ok(false),
            ["/show",name]=>println!("{}",self.store.render(name,true)?),
            ["/status"]=>println!("{:#}",self.status()),
            ["/reset"]=>{
                self.store.reset();
                log(self.quiet,"state-reset",json!({"revision":self.store.revision}));
                self.subscriptions.notify("mock device state reset",&self.store,true);
                println!("{:#}",self.status());
            }
            ["/notify",..]=>{
                let msg=line.trim().trim_start_matches("/notify").trim();
                self.subscriptions.notify(if msg.is_empty(){"manual mock notification"}else{msg},&self.store,false);
            }
            ["/subscriptions"]=>{
                let mut result=Vec::new();
                for &sid in self.peers.keys(){
                    if let Some(items)=self.subscriptions.status(sid)["dynamicSubscriptions"].as_array(){
                        result.extend_from_slice(items);
                    }
                }
                println!("{:#}",Value::Array(result));
            }
            ["/lifecycle",state,id,rest @ ..]=>{
                if !self.subscriptions.lifecycle(id,&format!("subscription-{state}"),rest.first().copied().unwrap_or("no-such-subscription"),false)?{eprintln!("Unknown subscription id: {id}");}
            }
            ["/terminate",id,rest @ ..]=>{
                if !self.subscriptions.lifecycle(id,"subscription-terminated",rest.first().copied().unwrap_or("no-such-subscription"),true)?{eprintln!("Unknown subscription id: {id}");}
            }
            _=>eprintln!("Unknown command. Use /status, /show, /reset, /notify, /subscriptions, /lifecycle, /terminate or /quit.")
        }
        self.tick();
        Ok(true)
    }
}
