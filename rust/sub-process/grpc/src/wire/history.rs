//! Bounded per-worker history. Events contain summaries only. Full decoded
//! records, metadata and hex remain here until a detail request arrives.
use super::{client::Call, server::Stream, *};
use chrono::{DateTime, Local};
use netnexus_contracts::grpc::{EVENT, EVENT_CLEARED, EVENT_MESSAGE, EVENT_SERVER};
use std::collections::{BTreeMap, VecDeque};

const MAX_RECORDS: usize = 1000;
const MAX_PAGE_SIZE: u64 = 500;
const DEFAULT_PAGE_SIZE: u64 = 20;
const MAX_RAW_HEX_BYTES: usize = 4096;
const SUMMARY_CHARS: usize = 160;
// Retain the latest record even when a single unusually large response
// exceeds the total payload budget.
const PAYLOAD_BUDGET: u64 = 256 * 1024 * 1024;

#[repr(u64)]
#[derive(Clone, Copy)]
pub(super) enum Event {
    MessageReceived = EVENT_MESSAGE,
    ServerStatus = EVENT_SERVER,
    HistoryCleared = EVENT_CLEARED,
    StreamUpdated = 5,
    ClientCallUpdated = 6,
}

pub(super) fn now() -> String {
    format_time(Local::now())
}
fn format_time(time: DateTime<Local>) -> String {
    time.format("%Y-%m-%d %H:%M:%S").to_string()
}

fn summarize(value: &Value) -> String {
    let mut summary = String::new();
    let mut prev_space = false;
    for (n, c) in value.to_string().chars().enumerate() {
        if n >= SUMMARY_CHARS {
            summary = summary.chars().take(SUMMARY_CHARS - 3).collect();
            summary.push_str("...");
            break;
        }
        if c.is_whitespace() {
            if !prev_space {
                summary.push(' ')
            }
            prev_space = true;
        } else {
            summary.push(c);
            prev_space = false;
        }
    }
    summary
}

pub(super) struct Payload {
    decoded: Value,
    warnings: Value,
    status: &'static str,
    error: String,
}

impl Payload {
    pub(super) fn invalid(&self) -> bool {
        self.status == "error"
    }
    pub fn decode(ep: &Endpoint, raw: &[u8], rules: &Value) -> Self {
        let ty = ep.message_type(false);
        match ep
            .registry
            .decode(ty.full_name(), raw, rules, MAX_RAW_HEX_BYTES)
        {
            Ok(mut result) => {
                let warnings = result["warnings"].take();
                let partial = warnings.as_array().is_some_and(|a| !a.is_empty());
                Self {
                    decoded: result["value"].take(),
                    warnings,
                    status: if partial { "partial" } else { "decoded" },
                    error: String::new(),
                }
            }
            Err(e) => Self {
                decoded: Value::Null,
                warnings: json!([]),
                status: "error",
                error: e.to_string(),
            },
        }
    }
    pub fn sent(decoded: Value) -> Self {
        Self {
            decoded,
            warnings: json!([]),
            status: "sent",
            error: String::new(),
        }
    }
}

struct Record {
    summary: Value,
    detail: Value,
    size: u64,
}
impl Record {
    fn matches(&self, q: &Value, keyword: &str) -> bool {
        let v = &self.summary;
        for key in ["role", "direction"] {
            let filter = text(&q[key]);
            if !filter.is_empty() && v[key] != filter {
                return false;
            }
        }
        for key in ["callId", "streamId"] {
            if number(&q[key]).is_some_and(|id| id > 0 && v[key] != id) {
                return false;
            }
        }
        keyword.is_empty()
            || ["fullName", "peer", "summary"]
                .iter()
                .any(|k| text(&v[*k]).to_lowercase().contains(keyword))
    }
}

pub(super) struct State {
    events: broadcast::Sender<Value>,
    status: Value,
    records: VecDeque<Record>,
    size: u64,
    sent: u64,
    received: u64,
    message_id: u64,
    pub(super) stream_id: u64,
    pub(super) call_id: u64,
    pub(super) streams: BTreeMap<u64, Stream>,
    pub(super) calls: BTreeMap<u64, Call>,
}

impl State {
    pub fn new(events: broadcast::Sender<Value>) -> Self {
        Self {
            events,
            status: Value::Null,
            records: VecDeque::new(),
            size: 0,
            sent: 0,
            received: 0,
            message_id: 0,
            stream_id: 0,
            call_id: 0,
            streams: BTreeMap::new(),
            calls: BTreeMap::new(),
        }
    }
    pub fn running(&self) -> bool {
        self.status["status"] == "running"
    }
    pub fn status(&self) -> Value {
        let mut status = self.status.clone();
        if !status.is_null() {
            status["stats"] = self.stats();
        }
        json!({"running":self.running(),"workerAlive":true,"status":status})
    }

    pub fn started(&mut self, mut status: Value) -> Value {
        self.records.clear();
        self.size = 0;
        self.message_id = 0;
        self.received = 0;
        self.sent = 0;
        status["stats"] = self.stats();
        self.status = status.clone();
        self.emit(Event::ServerStatus, status.clone());
        status
    }

    pub fn stopped(&mut self) {
        if !self.running() {
            return;
        }
        self.status["status"] = json!("stopped");
        self.status["stats"] = self.stats();
        self.emit(Event::ServerStatus, self.status.clone());
        self.records.clear();
        self.size = 0;
    }

    fn stats(&self) -> Value {
        let last = self
            .records
            .front()
            .map(|r| &r.summary)
            .unwrap_or(&Value::Null);
        let field = |name: &str| last[name].as_str().unwrap_or("-");
        json!({
            "messageCount":self.records.len(),
            "totalReceived":self.received,
            "totalSent":self.sent,
            "activeStreams":self.streams.len(),
            "activeClientCalls":self.active_calls(),
            "lastMessageAt":field("timestamp"),
            "lastPeer":field("peer"),
            "lastMethod":field("fullName")
        })
    }

    pub(super) fn emit(&self, kind: Event, data: Value) {
        let mut payload = json!({"type":kind as u64,"data":data});
        if !matches!(kind, Event::ServerStatus) {
            payload["stats"] = self.stats();
        }
        let _ = self.events.send(json!({"type":EVENT,"data":payload}));
    }

    pub(super) fn record(
        &mut self,
        ep: &Endpoint,
        raw: &[u8],
        payload: Payload,
        metadata: Value,
    ) -> Value {
        self.message_id += 1;
        let sent = payload.status == "sent";
        let client = ep.call.is_some();
        let role = if client { "client" } else { "server" };
        let direction = if sent { "outbound" } else { "inbound" };
        if sent {
            self.sent += 1
        } else {
            self.received += 1
        };
        let method = &ep.method;
        let ty = ep.message_type(sent);
        let time = Local::now();
        let preview = if payload.error.is_empty() {
            summarize(&payload.decoded)
        } else {
            payload.error.clone()
        };
        let summary = json!({
            "id":self.message_id,"timestamp":format_time(time),"role":role,"direction":direction,
            "peer":ep.peer,"service":method.parent_service().full_name(),"method":method.name(),
            "fullName":method.full_name(),"kind":method_kind(method),"typeName":ty.full_name(),
            "streamId":ep.stream,"callId":ep.call,"byteLength":raw.len(),"status":payload.status,
            "summary":preview
        });
        let mut hex = hex::encode(&raw[..raw.len().min(MAX_RAW_HEX_BYTES)]);
        if raw.len() > MAX_RAW_HEX_BYTES {
            hex.push_str(&format!("...({} bytes)", raw.len()));
        }
        let mut detail = summary.clone();
        detail["timestampMs"] = json!(time.timestamp_millis());
        detail["metadata"] = metadata;
        detail["rawHex"] = Value::String(hex);
        detail["decoded"] = payload.decoded;
        detail["warnings"] = payload.warnings;
        detail["error"] = Value::String(payload.error);
        let size = raw.len() as u64;
        self.size += size;
        self.records.push_front(Record {
            summary: summary.clone(),
            detail,
            size,
        });
        while self.records.len() > MAX_RECORDS
            || (self.size > PAYLOAD_BUDGET && self.records.len() > 1)
        {
            if let Some(old) = self.records.pop_back() {
                self.size -= old.size;
            }
        }
        if let Some(stream) = ep.stream.and_then(|id| self.streams.get_mut(&id)) {
            stream.view[direction] = json!(stream.view[direction].as_u64().unwrap_or_default() + 1);
        }
        if let Some(call) = ep.call.and_then(|id| self.calls.get_mut(&id)) {
            let count = if sent { "requests" } else { "responses" };
            call.view[count] = json!(call.view[count].as_u64().unwrap_or_default() + 1);
            if !sent {
                call.view["lastResponseId"] = json!(self.message_id);
            }
        }
        self.emit(Event::MessageReceived, summary.clone());
        summary
    }

    pub fn clear(&mut self) {
        self.records.clear();
        self.size = 0;
        self.emit(Event::HistoryCleared, Value::Null);
    }
    pub fn history(&self, query: &Value) -> Value {
        let page = number(&query["page"]).unwrap_or(1).max(1);
        let page_size = number(&query["pageSize"])
            .unwrap_or(DEFAULT_PAGE_SIZE)
            .clamp(1, MAX_PAGE_SIZE);
        let offset = (page - 1).saturating_mul(page_size);
        let keyword = text(&query["keyword"]).to_lowercase();
        let mut total = 0;
        let mut list = Vec::new();
        for record in &self.records {
            if !record.matches(query, &keyword) {
                continue;
            }
            if total >= offset && list.len() < page_size as usize {
                list.push(&record.summary);
            }
            total += 1;
        }
        json!({"list":list,"total":total,"page":page,"pageSize":page_size,"stats":self.stats()})
    }
    pub fn detail(&self, id: u64) -> Result<Value> {
        self.records
            .iter()
            .find(|record| record.summary["id"] == id)
            .map(|record| record.detail.clone())
            .ok_or_else(|| anyhow!("消息不存在或已被清理"))
    }
}
