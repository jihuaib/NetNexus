//! Request history and active accounting sessions. Mutations and their events
//! are ordered together across all TCP connections of this listener.
use crate::{
    wire::{self, Accounting, AuthStatus, Header, Request},
    HISTORY_CLEARED, REQUEST_RECEIVED, SESSION_UPDATED,
};
use chrono::{SecondsFormat, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
};
use tokio::sync::broadcast;

const MAX_SESSIONS: usize = 10_000;
// Leave space for framing on the worker HTTP and event transports. Large
// session changes carry the count only; clients refresh from the list API.
const MAX_LIST_BYTES: usize = 24 * 1024 * 1024;
const MAX_SESSION_EVENT_BYTES: usize = 128 * 1024;

impl Request {
    pub fn argument(&self, prefix: &str) -> &str {
        self.arguments
            .iter()
            .find_map(|arg| arg.strip_prefix(prefix))
            .unwrap_or_default()
    }

    pub fn command(&self) -> String {
        let command = self.argument("cmd=");
        let args = self
            .arguments
            .iter()
            .filter_map(|arg| arg.strip_prefix("cmd-arg="))
            .filter(|&arg| arg != "<cr>");
        std::iter::once(command)
            .chain(args)
            .filter(|arg| !arg.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    // Authentication data is never a Request field. Also avoid copying
    // sensitive vendor attributes or credential-setting commands into history.
    fn redact(&mut self) {
        let mut sensitive_command = false;
        for arg in &mut self.arguments {
            let Some((key, value)) = arg.split_once(['=', '*']) else {
                continue;
            };
            let key = key.to_ascii_lowercase();
            if matches!(key.as_str(), "cmd" | "cmd-arg") {
                let lower = value.to_ascii_lowercase();
                if lower
                    .split_whitespace()
                    .any(|token| matches!(token, "password" | "secret" | "shared-key"))
                {
                    sensitive_command = true;
                }
                if sensitive_command {
                    *arg = format!("{key}=***");
                }
            } else if key.contains("password") || key.contains("secret") || key == "key" {
                *arg = format!("{key}=***");
            }
        }
    }
}

pub enum Decision<'a> {
    Authentication(AuthStatus, &'static str),
    Authorization(Option<&'a [String]>),
    Accounting(Accounting),
    Error(&'static str),
    Ignored,
    Rejected,
}

pub struct Reply {
    pub body: Vec<u8>,
    pub pending: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Accepted,
    Rejected,
    Pending,
    Accounted,
    Error,
    Ignored,
}

struct Row {
    value: Value,
    bytes: usize,
}

impl Row {
    fn new(value: Value) -> Self {
        let bytes = value.to_string().len();
        Self { value, bytes }
    }
}

pub struct History {
    limit: usize,
    events: broadcast::Sender<Value>,
    counter: u64,
    requests: VecDeque<Row>,
    request_bytes: usize,
    sessions: HashMap<String, Row>,
    session_bytes: usize,
}

impl History {
    pub fn new(limit: usize, events: broadcast::Sender<Value>) -> Self {
        Self {
            limit,
            events,
            counter: 0,
            requests: VecDeque::new(),
            request_bytes: 0,
            sessions: HashMap::new(),
            session_bytes: 0,
        }
    }

    pub fn stats(&self) -> Value {
        let last = self.requests.front().map(|row| &row.value);
        let client = last.map_or_else(
            || "-".to_owned(),
            |r| {
                format!(
                    "{}:{}",
                    r["clientAddress"].as_str().unwrap_or_default(),
                    r["clientPort"]
                )
            },
        );
        json!({
            "requestCount": self.requests.len(),
            "sessionCount": self.sessions.len(),
            "lastRequestAt": last.map(|row| &row["timestamp"]),
            "lastClient": client,
        })
    }

    pub fn requests(&self) -> Value {
        Value::Array(self.requests.iter().map(|row| row.value.clone()).collect())
    }

    pub fn sessions(&self) -> Value {
        let mut sessions: Vec<_> = self.sessions.values().map(|row| &row.value).collect();
        sessions.sort_by_key(|row| std::cmp::Reverse(row["lastUpdateAt"].as_str()));
        json!(sessions)
    }

    pub fn clear(&mut self) {
        self.requests.clear();
        self.request_bytes = 0;
        let _ = self
            .events
            .send(json!({"type": HISTORY_CLEARED, "data": null}));
    }

    fn session_event(&self) {
        let mut data = json!({"sessionCount": self.sessions.len()});
        if self.session_bytes <= MAX_SESSION_EVENT_BYTES {
            data["sessions"] = self.sessions();
        }
        let _ = self
            .events
            .send(json!({"type": SESSION_UPDATED, "data": data}));
    }

    fn account(
        &mut self,
        peer: SocketAddr,
        session: u32,
        kind: Accounting,
        request: &Request,
        now: &str,
    ) -> Result<&'static str, &'static str> {
        let (label, message) = match kind {
            Accounting::Start => ("Start", "Accounting Start"),
            Accounting::Stop => ("Stop", "Accounting Stop"),
            Accounting::Watchdog => ("Watchdog", "Accounting Watchdog"),
            Accounting::Invalid => return Err("Invalid accounting flags"),
        };
        let task = request.argument("task_id=");
        let ip = peer.ip().to_canonical();
        let key = if !task.is_empty() {
            format!("{ip}:{task}")
        } else if request.port.is_empty() {
            format!("{ip}:{}:{session}", request.user)
        } else {
            format!("{ip}:{}:{}", request.user, request.port)
        };
        if matches!(kind, Accounting::Stop) {
            if let Some(previous) = self.sessions.remove(&key) {
                self.session_bytes -= previous.bytes;
            }
            return Ok(message);
        }

        let existing = self.sessions.get(&key);
        if existing.is_none() && self.sessions.len() >= MAX_SESSIONS {
            return Err("Accounting session limit reached");
        }
        let started = existing
            .and_then(|row| row.value["startedAt"].as_str())
            .unwrap_or(now);
        let row = Row::new(json!({
            "key": key,
            "startedAt": started,
            "userName": request.user,
            "clientAddress": ip,
            "clientPort": peer.port(),
            "remoteAddress": request.remote_address,
            "port": request.port,
            "service": request.argument("service="),
            "command": request.command(),
            "taskId": task,
            "lastStatusText": label,
            "lastUpdateAt": now,
            "arguments": request.arguments,
        }));
        let bytes = self.session_bytes - existing.map_or(0, |old| old.bytes) + row.bytes;
        if bytes > MAX_LIST_BYTES {
            return Err("Accounting session limit reached");
        }
        self.session_bytes = bytes;
        self.sessions.insert(key, row);
        Ok(message)
    }

    pub fn record(
        &mut self,
        peer: SocketAddr,
        header: Option<Header>,
        mut request: Request,
        decision: Decision<'_>,
    ) -> Option<Reply> {
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        request.redact();
        let (status, response, message, body) = match decision {
            Decision::Authentication(code, msg) => {
                let (status, response) = match code {
                    AuthStatus::Pass => (Status::Accepted, "PASS"),
                    AuthStatus::Fail => (Status::Rejected, "FAIL"),
                    AuthStatus::GetUser => (Status::Pending, "GETUSER"),
                    AuthStatus::GetPass => (Status::Pending, "GETPASS"),
                    AuthStatus::Error => (Status::Error, "ERROR"),
                };
                (
                    status,
                    response,
                    msg,
                    Some(wire::authentication_reply(code, msg)),
                )
            }
            Decision::Authorization(args) => {
                let (status, response, msg) = if args.is_some() {
                    (Status::Accepted, "PASS_ADD", "Authorization passed")
                } else {
                    (Status::Rejected, "FAIL", "Authorization failed")
                };
                (
                    status,
                    response,
                    msg,
                    Some(wire::authorization_reply(args, msg)),
                )
            }
            Decision::Accounting(kind) => {
                let session = header.expect("accounting requires a parsed header").session;
                match self.account(peer, session, kind, &request, &now) {
                    Ok(msg) => (
                        Status::Accounted,
                        "SUCCESS",
                        msg,
                        Some(wire::accounting_reply(true, "Accounting recorded")),
                    ),
                    Err(msg) => (
                        Status::Error,
                        "ERROR",
                        msg,
                        Some(wire::accounting_reply(false, msg)),
                    ),
                }
            }
            Decision::Ignored => (Status::Ignored, "-", "未知客户端，连接已拒绝", None),
            Decision::Rejected => (Status::Rejected, "-", "服务器不允许未加密报文", None),
            Decision::Error(msg) => (Status::Error, "-", msg, None),
        };
        self.counter += 1;
        let entry = Row::new(json!({
            "id": self.counter,
            "timestamp": now,
            "clientAddress": peer.ip().to_canonical(),
            "clientPort": peer.port(),
            "sessionId": header.map(|h| h.session),
            "sequence": header.map(|h| h.sequence),
            "version": header.map_or_else(|| "-".into(), |h| format!("{:#x}", h.version)),
            "type": header.map(|h| h.kind as u8),
            "typeName": header.map_or("Protocol Error", |h| h.kind.name()),
            "userName": request.user,
            "port": request.port,
            "remoteAddress": request.remote_address,
            "command": request.command(),
            "arguments": request.arguments,
            "status": status,
            "responseStatus": response,
            "message": message,
        }));
        self.request_bytes += entry.bytes;
        self.requests.push_front(entry);
        while self.requests.len() > self.limit || self.request_bytes > MAX_LIST_BYTES {
            self.request_bytes -= self.requests.pop_back().unwrap().bytes;
        }
        let _ = self.events.send(json!({
            "type": REQUEST_RECEIVED,
            "data": self.requests[0].value,
            "stats": self.stats(),
        }));
        if matches!(status, Status::Accounted) {
            self.session_event();
        }
        body.map(|body| Reply {
            body,
            pending: matches!(status, Status::Pending),
        })
    }
}
