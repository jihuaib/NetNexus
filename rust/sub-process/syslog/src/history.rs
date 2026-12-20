use crate::{
    framing::Outcome,
    parser::{parse, Parsed},
};
use chrono::Local;
use serde_json::{json, Value};
use std::{collections::VecDeque, net::SocketAddr, sync::Arc};
use tokio::sync::{broadcast, Mutex};

const FIRST_PAGE: usize = 1;
const DEFAULT_PAGE_SIZE: usize = 20;
const MAX_PAGE_SIZE: usize = 100;
const SUMMARY_CHARS: usize = 160;
const ELLIPSIS: &str = "...";
const PREVIEW_BYTES: usize = 256;
const HISTORY_LIMIT: usize = 500;

// Keep one bounded packet copy. Only detail requests need the raw body
// and structured data.
struct Entry {
    id: u64,
    summary: Value,
    packet: Box<[u8]>,
    error: Option<&'static str>,
}

fn summarize(input: &str) -> String {
    let mut summary = String::new();
    let mut space = false;
    for c in input.chars() {
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space && !summary.is_empty() {
            summary.push(' ');
        }
        summary.push(c);
        space = false;
        if summary.len() > SUMMARY_CHARS * char::MAX.len_utf8() {
            break;
        }
    }
    if summary.chars().count() > SUMMARY_CHARS {
        let keep = SUMMARY_CHARS - ELLIPSIS.chars().count();
        summary.truncate(summary.char_indices().nth(keep).unwrap().0);
        summary.push_str(ELLIPSIS);
    }
    summary
}

fn preview(field: &str) -> &str {
    // A malformed header may contain a token as long as the whole packet.
    &field[..field.floor_char_boundary(PREVIEW_BYTES)]
}

impl Entry {
    fn new(
        id: u64,
        peer: SocketAddr,
        protocol: &str,
        packet: &[u8],
        limit: usize,
        outcome: Outcome,
    ) -> Self {
        let bytes = &packet[..packet.len().min(limit)];
        let input = String::from_utf8_lossy(bytes);
        let (parsed, error) = match outcome {
            Outcome::Error(reason) => (Parsed::raw(&input, reason), Some(reason)),
            _ => (parse(&input), None),
        };
        let (status, note) = match outcome {
            Outcome::Error(reason) => ("error", reason),
            Outcome::Truncated => ("truncated", "TCP消息超过最大长度，已按限制截断"),
            _ if packet.len() > limit => ("truncated", "消息超过最大长度，已截断"),
            _ if !parsed.error.is_empty() => ("invalid", parsed.error),
            _ => ("received", "接收成功"),
        };
        let message = if parsed.message.is_empty() {
            parsed.raw
        } else {
            parsed.message
        };
        let summary = json!({
            "id": id,
            "timestamp": Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            "clientAddress": peer.ip().to_string(),
            "clientPort": peer.port(),
            "ipVersion": if peer.is_ipv4() { "IPv4" } else { "IPv6" },
            "transport": protocol,
            "byteLength": packet.len(),
            "status": status,
            "format": parsed.format,
            "priority": parsed.priority,
            "facilityName": parsed.facility_name(),
            "severityName": parsed.severity_name(),
            "syslogTimestamp": preview(&parsed.timestamp),
            "hostname": preview(parsed.hostname),
            "appName": preview(parsed.app),
            "summary": summarize(message),
            "note": note,
        });
        Self {
            id,
            summary,
            packet: bytes.into(),
            error,
        }
    }

    fn detail(&self) -> Value {
        let input = String::from_utf8_lossy(&self.packet);
        let parsed = match self.error {
            Some(reason) => Parsed::raw(&input, reason),
            None => parse(&input),
        };
        let mut data = self.summary.clone();
        data["receivedAt"] = data["timestamp"].clone();
        data["rawMessage"] = json!(parsed.raw);
        data["facilityCode"] = json!(parsed.facility);
        data["severityCode"] = json!(parsed.severity);
        data["version"] = parsed.version.map_or_else(|| json!("-"), Value::from);
        data["syslogTimestamp"] = json!(parsed.timestamp);
        data["hostname"] = json!(parsed.hostname);
        data["appName"] = json!(parsed.app);
        data["procId"] = json!(parsed.proc_id);
        data["msgId"] = json!(parsed.msg_id);
        data["structuredData"] = json!(parsed.structured);
        data["tag"] = json!(parsed.tag);
        data["message"] = json!(parsed.message);
        data["parseError"] = json!(parsed.error);
        data
    }
}

#[derive(Default)]
pub(crate) struct History {
    entries: VecDeque<Entry>,
    total: u64,
}

impl History {
    pub fn stats(&self) -> Value {
        let last = self.entries.front().map(|entry| &entry.summary);
        let field = |name: &str| last.and_then(|row| row[name].as_str()).unwrap_or("-");
        let client = last.map_or_else(
            || "-".to_owned(),
            |row| format!("{}:{}", field("clientAddress"), row["clientPort"]),
        );
        json!({
            "messageCount": self.entries.len(),
            "totalReceived": self.total,
            "lastMessageAt": field("timestamp"),
            "lastClient": client,
            "lastSeverity": field("severityName"),
            "lastFacility": field("facilityName")
        })
    }

    pub fn list(&self, query: &Value) -> Value {
        let positive = |value: &Value, fallback| {
            value
                .as_u64()
                .or_else(|| value.as_str()?.parse::<u64>().ok())
                .and_then(|n| usize::try_from(n).ok())
                .filter(|&n| n > 0)
                .unwrap_or(fallback)
        };
        let page = positive(&query["page"], FIRST_PAGE);
        let size = positive(&query["pageSize"], DEFAULT_PAGE_SIZE).min(MAX_PAGE_SIZE);
        let start = (page - FIRST_PAGE).saturating_mul(size);
        let rows: Vec<_> = self
            .entries
            .iter()
            .skip(start)
            .take(size)
            .map(|entry| &entry.summary)
            .collect();
        json!({"list": rows, "total": self.entries.len(), "page": page, "pageSize": size})
    }

    pub fn detail(&self, id: u64) -> Option<Value> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .map(Entry::detail)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[derive(Clone)]
pub(crate) struct Sink {
    pub history: Arc<Mutex<History>>,
    pub events: broadcast::Sender<Value>,
    pub limit: usize,
}

impl Sink {
    pub async fn record(&self, peer: SocketAddr, protocol: &str, bytes: &[u8], outcome: Outcome) {
        // Serializing insertion and notification preserves event order across connections
        // and prevents queued records from being delivered after a history clear.
        let mut history = self.history.lock().await;
        history.total += 1;
        let row = Entry::new(history.total, peer, protocol, bytes, self.limit, outcome);
        if history.entries.len() == HISTORY_LIMIT {
            history.entries.pop_back();
        }
        history.entries.push_front(row);
        if self.events.receiver_count() > 0 {
            let _ = self.events.send(json!({
                "type": crate::event::MESSAGE_RECEIVED, "data": history.entries[0].summary, "stats": history.stats()
            }));
        }
    }

    pub async fn clear(&self) {
        let mut history = self.history.lock().await;
        history.clear();
        let _ = self.events.send(
            json!({"type": crate::event::HISTORY_CLEARED, "data": null, "stats": history.stats()}),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn window_paging_lag_and_clear_do_not_reset_ids() {
        let (events, mut subscription) = broadcast::channel(2);
        let sink = Sink {
            history: Arc::default(),
            events,
            limit: 8192,
        };
        let addr = "127.0.0.1:9000".parse().unwrap();
        for _ in 0..=HISTORY_LIMIT {
            sink.record(addr, "UDP", b"<13>log", Outcome::Complete)
                .await;
        }
        assert!(matches!(
            subscription.recv().await,
            Err(broadcast::error::RecvError::Lagged(_))
        ));
        {
            let history = sink.history.lock().await;
            assert_eq!(history.stats()["messageCount"], 500);
            assert!(history.detail(1).is_none());
            let page = history.list(&json!({"page":"2","pageSize":999}));
            assert_eq!(page["list"][0]["id"], 401);
            assert!(page["list"][0]["rawMessage"].is_null());
            assert_eq!(page["list"].as_array().unwrap().len(), 100);
            assert_eq!(history.list(&json!({"page":u64::MAX}))["list"], json!([]));
            assert_eq!(history.list(&json!({"pageSize":-1}))["pageSize"], 20);
        }
        sink.clear().await;
        sink.record(addr, "UDP", b"<13>next", Outcome::Complete)
            .await;
        let history = sink.history.lock().await;
        assert_eq!(history.stats()["totalReceived"], 502);
        assert_eq!(history.detail(502).unwrap()["message"], "next");
        assert!(history.detail(501).is_none());
    }

    #[test]
    fn unicode_summary_truncates_on_character_boundaries() {
        assert_eq!(summarize("  甲\n\t  乙  "), "甲 乙");
        assert_eq!(
            summarize(&"字".repeat(161)),
            format!("{}...", "字".repeat(157))
        );
    }
}
