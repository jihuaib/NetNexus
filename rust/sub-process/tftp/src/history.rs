use crate::wire::{Direction, Request, DEFAULT_BLOCK_SIZE};
use chrono::Local;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    net::{IpAddr, SocketAddr},
    sync::Arc,
};
use tokio::sync::{broadcast, Mutex};

const EVENT_CAPACITY: usize = 256;
const HISTORY_LIMIT: usize = 200;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    id: u64,
    timestamp: String,
    client_address: IpAddr,
    client_port: u16,
    ip_version: &'static str,
    #[serde(rename = "type")]
    direction: Direction,
    filename: String,
    mode: String,
    pub block_size: usize,
    pub bytes: u64,
    pub total_size: u64,
    pub blocks: u64,
    pub status: &'static str,
    pub message: String,
}

#[derive(Default)]
struct Log {
    counter: u64,
    entries: VecDeque<Record>,
}

impl Log {
    fn stats(&self) -> Value {
        let last = self.entries.front();
        json!({
            "transferCount": self.entries.len(),
            "lastTransferAt": last.map_or("-", |entry| &entry.timestamp),
            "lastClient": last.map(|entry| SocketAddr::new(entry.client_address, entry.client_port).to_string())
                .unwrap_or_else(|| "-".to_owned())
        })
    }
}

#[derive(Clone)]
pub struct History {
    log: Arc<Mutex<Log>>,
    pub events: broadcast::Sender<Value>,
}

impl History {
    pub fn new() -> Self {
        Self {
            log: Default::default(),
            events: broadcast::channel(EVENT_CAPACITY).0,
        }
    }

    pub async fn begin(&self, request: &Request, peer: SocketAddr) -> Record {
        let mut log = self.log.lock().await;
        log.counter += 1;
        let entry = Record {
            id: log.counter,
            timestamp: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            client_address: peer.ip(),
            client_port: peer.port(),
            ip_version: if peer.is_ipv4() { "IPv4" } else { "IPv6" },
            direction: request.direction,
            filename: request.filename.clone(),
            mode: request.mode.clone(),
            block_size: request.block_size.unwrap_or(DEFAULT_BLOCK_SIZE),
            bytes: 0,
            total_size: request.tsize.unwrap_or_default(),
            blocks: 0,
            status: "transferring",
            message: match request.direction {
                Direction::Read => "开始下载",
                Direction::Write => "开始上传",
            }
            .to_owned(),
        };
        log.entries.push_front(entry.clone());
        log.entries.truncate(HISTORY_LIMIT);
        self.publish(&entry, &log);
        entry
    }

    pub async fn update(&self, entry: &Record) {
        let mut log = self.log.lock().await;
        // An in-flight request must not resurrect records after clear or eviction.
        if let Some(saved) = log.entries.iter_mut().find(|r| r.id == entry.id) {
            saved.clone_from(entry);
            self.publish(entry, &log);
        }
    }

    fn publish(&self, entry: &Record, log: &Log) {
        let _ = self.events.send(json!({
            "type": crate::event::TRANSFER_UPDATE, "data": entry, "stats": log.stats()
        }));
    }

    pub async fn list(&self) -> Value {
        json!(self.log.lock().await.entries)
    }

    pub async fn stats(&self) -> Value {
        self.log.lock().await.stats()
    }

    pub async fn clear(&self) {
        let mut log = self.log.lock().await;
        log.entries.clear();
        let _ = self.events.send(json!({
            "type": crate::event::HISTORY_CLEARED, "data":null, "stats": log.stats()
        }));
    }

    pub async fn reset(&self) {
        *self.log.lock().await = Log::default();
    }
}
