use crate::{
    access::{self, Challenges},
    config::Config,
    network::Service,
    sessions::Sessions,
    wire::*,
    HISTORY_CLEARED, REQUEST_RECEIVED, SESSION_UPDATED,
};
use chrono::{SecondsFormat, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    time::{Duration, Instant},
};
use tokio::sync::broadcast;

const MAX_HISTORY_BYTES: usize = 16 * 1024 * 1024;
const MAX_CACHED: usize = 4096;
const CLEANUP_INTERVAL: Duration = Duration::from_secs(1);

pub struct Reply {
    code: u8,
    pub message: String,
    pub attrs: Attributes,
    pub changed: bool,
    pub session_key: Option<String>,
}

impl Reply {
    pub fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            attrs: Attributes::default(),
            changed: false,
            session_key: None,
        }
    }

    fn status(&self) -> &'static str {
        match self.code {
            ACCESS_ACCEPT => "accepted",
            ACCESS_REJECT => "rejected",
            ACCESS_CHALLENGE => "challenged",
            ACCOUNTING_RESPONSE => "accounted",
            COA_ACK | DISCONNECT_ACK => "ack",
            COA_NAK | DISCONNECT_NAK => "nak",
            _ => "error",
        }
    }
}

struct Cached {
    fingerprint: [u8; 32],
    response: Vec<u8>,
    expires: Instant,
}

pub struct Engine {
    config: Config,
    sessions: Sessions,
    pending: Challenges,
    cached: HashMap<(Service, SocketAddr, u8), Cached>,
    cleanup_at: Instant,
    events: broadcast::Sender<Value>,
    counter: u64,
    history: VecDeque<(Value, usize)>,
    history_bytes: usize,
}

impl Engine {
    pub fn new(config: Config, events: broadcast::Sender<Value>) -> Self {
        Self {
            config,
            sessions: Sessions::default(),
            pending: Challenges::default(),
            cached: HashMap::new(),
            cleanup_at: Instant::now(),
            events,
            counter: 0,
            history: VecDeque::new(),
            history_bytes: 0,
        }
    }

    pub fn sessions(&self) -> Value {
        self.sessions.list()
    }

    pub fn requests(&self) -> Value {
        Value::Array(
            self.history
                .iter()
                .map(|(record, _)| record.clone())
                .collect(),
        )
    }

    pub fn update_stats(&self, data: &mut Value) {
        data["requestCount"] = json!(self.history.len());
        data["sessionCount"] = json!(self.sessions.len());
        if let Some((last, _)) = self.history.front() {
            data["lastRequestAt"] = last["timestamp"].clone();
            data["lastClient"] = json!(format!(
                "{}:{}",
                last["clientAddress"].as_str().unwrap_or("-"),
                last["clientPort"]
            ));
        } else {
            data["lastRequestAt"] = json!("-");
            data["lastClient"] = json!("-");
        }
    }

    pub fn clear(&mut self) {
        self.history.clear();
        self.history_bytes = 0;
        let mut stats = json!({});
        self.update_stats(&mut stats);
        let _ = self
            .events
            .send(json!({"type":HISTORY_CLEARED,"data":null,"stats":stats}));
    }

    fn record(&mut self, mut record: Value) {
        self.counter += 1;
        record["id"] = json!(self.counter);
        let bytes = record.to_string().len();
        self.history.push_front((record.clone(), bytes));
        self.history_bytes += bytes;
        while self.history.len() > self.config.settings.max_history
            || self.history_bytes > MAX_HISTORY_BYTES
        {
            if let Some((_, removed)) = self.history.pop_back() {
                self.history_bytes -= removed;
            }
        }
        let mut stats = json!({});
        self.update_stats(&mut stats);
        let _ = self
            .events
            .send(json!({"type":REQUEST_RECEIVED,"data":record,"stats":stats}));
    }

    pub fn process(
        &mut self,
        service: Service,
        peer: SocketAddr,
        datagram: &[u8],
    ) -> Option<Vec<u8>> {
        let secret = self.config.secret(peer.ip())?;
        let timestamp = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let mut record = json!({
            "service":service.name(),"timestamp":timestamp,"clientAddress": peer.ip(), "clientPort":peer.port(),
            "code":"-", "codeName":"-", "identifier":"-", "userName":"-","authMethod":"-",
            "status":"error", "packetLength":datagram.len()
        });
        let packet = match Packet::parse(datagram) {
            Ok(packet) => packet,
            Err(message) => {
                record["message"] = json!(message);
                self.record(record);
                return None;
            }
        };
        record["code"] = json!(packet.code);
        record["codeName"] = json!(code_name(packet.code));
        record["identifier"] = json!(packet.id);
        record["packetLength"] = json!(packet.raw.len());
        let user = packet.text(USER_NAME);
        if !user.is_empty() {
            record["userName"] = json!(user);
        }
        if service == Service::Auth {
            record["authMethod"] = json!(access::method(&packet));
        }
        record["attributes"] = packet.summary();
        record["status"] = json!("ignored");
        if !service.accepts(packet.code) {
            record["message"] = json!("端口与请求类型不符");
            self.record(record);
            return None;
        }
        let now = Instant::now();
        if now >= self.cleanup_at {
            self.cached.retain(|_, entry| entry.expires > now);
            self.pending.expire(now);
            self.cleanup_at = now + CLEANUP_INTERVAL;
        }
        let key = (service, peer, packet.id);
        let fingerprint = Sha256::digest(packet.raw).into();
        if let Some(cached) = self
            .cached
            .get(&key)
            .filter(|v| v.expires > now && v.fingerprint == fingerprint)
        {
            let response = cached.response.clone();
            record["message"] = json!("重复请求，已重放缓存响应");
            self.record(record);
            return Some(response);
        }
        if let Err(message) =
            packet.verify(secret, self.config.settings.require_message_authenticator)
        {
            record["message"] = json!(message);
            self.record(record);
            return None;
        }
        let outcome = match service {
            Service::Auth => Ok(self
                .pending
                .access(&self.config, &packet, secret, peer.ip())),
            Service::Accounting => self.sessions.account(&packet, peer.ip(), &timestamp),
            Service::DynamicAuth => Ok(self.sessions.dynamic(&packet, &timestamp)),
        };
        let result = outcome.and_then(|mut reply| {
            let bytes = packet.respond(reply.code, std::mem::take(&mut reply.attrs), secret)?;
            record["status"] = json!(reply.status());
            record["message"] = json!(reply.message);
            record["responseCode"] = json!(reply.code);
            record["responseCodeName"] = json!(code_name(reply.code));
            if let Some(key) = reply.session_key {
                record["sessionKey"] = json!(key);
            }
            if reply.changed {
                let _ = self
                    .events
                    .send(json!({"type":SESSION_UPDATED,"data":self.sessions.event()}));
            }
            if self.cached.len() < MAX_CACHED || self.cached.contains_key(&key) {
                self.cached.insert(
                    key,
                    Cached {
                        fingerprint,
                        response: bytes.clone(),
                        expires: now + self.config.ttl(),
                    },
                );
            }
            Ok(bytes)
        });
        if let Err(message) = result {
            record["status"] = json!("error");
            record["message"] = json!(message);
        }
        self.record(record);
        result.ok()
    }
}
