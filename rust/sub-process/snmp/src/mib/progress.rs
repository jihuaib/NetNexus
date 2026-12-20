use super::index::Report;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

const PROGRESS_INTERVAL: Duration = Duration::from_millis(80);
const MAX_PROGRESS_ID_BYTES: usize = 128;

pub struct Progress<'a> {
    events: &'a broadcast::Sender<Value>,
    id: String,
    last: Option<Instant>,
    pending: Option<Value>,
    phase: &'static str,
    pub total: usize,
    scanned: usize,
    compiled: usize,
    failed: usize,
    skipped: usize,
}

pub fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl<'a> Progress<'a> {
    pub fn new(events: &'a broadcast::Sender<Value>, data: &Value) -> Self {
        let id = data["progressId"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= MAX_PROGRESS_ID_BYTES)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("mib-{}", chrono::Utc::now().timestamp_micros()));
        Self {
            events,
            id,
            last: None,
            pending: None,
            phase: "",
            total: 0,
            scanned: 0,
            compiled: 0,
            failed: 0,
            skipped: 0,
        }
    }

    fn send(&mut self, phase: &'static str, message: &str, details: Value) {
        let now = Instant::now();
        let force = self.phase != phase
            || !matches!(phase, "compiling" | "scanning")
            || details["fileStatus"] == "failed";
        let completed = self.compiled + self.failed + self.skipped;
        let ratio = |n: usize| (n * 100 + self.total / 2) / self.total.max(1);
        let percent = match phase {
            "completed" => 100,
            "indexing" | "caching" => 99,
            "scanning" => ratio(self.scanned),
            _ => ratio(completed).min(99),
        };
        let mut event = json!({
            "progressId":self.id,"phase":phase,"message":message,"completed":completed,
            "total":self.total,"percent":percent,"scanned":self.scanned,"scanTotal":self.total,
            "counts":{"compiled":self.compiled,"skipped":self.skipped,"failed":self.failed},
            "filePath":"","fileName":"","fileStatus":""
        });
        if let Value::Object(extras) = details {
            event.as_object_mut().unwrap().extend(extras);
        }
        // Coalesce fast updates within a phase, preserving the final file of
        // each batch and the failure diagnostics displayed by the monitor.
        if force {
            if let Some(previous) = self.pending.take() {
                let _ = self.events.send(previous);
            }
        } else if self
            .last
            .is_some_and(|t| now.duration_since(t) < PROGRESS_INTERVAL)
        {
            self.pending = Some(event);
            return;
        }
        self.pending = None;
        self.phase = phase;
        self.last = Some(now);
        let _ = self.events.send(event);
    }

    pub fn phase(&mut self, phase: &'static str, message: &str) {
        self.send(phase, message, Value::Null);
    }
    pub fn scan(&mut self, path: &str) {
        self.scanned += 1;
        self.send(
            "scanning",
            "正在读取 MIB 文件",
            json!({"filePath":path,"fileName":basename(path)}),
        );
    }
    pub fn batch(&mut self, count: usize, path: &str) {
        self.send(
            "serializing",
            &format!("正在解析当前批次（{count} 个文件）"),
            json!({"batchSize":count,"filePath":path,"fileName":basename(path)}),
        );
    }
    pub fn record(&mut self, report: &mut Report, path: &str, status: &str, msg: &str) {
        let records = match status {
            "compiled" => {
                self.compiled += 1;
                &mut report.loaded_files
            }
            "skipped" => {
                self.skipped += 1;
                &mut report.skipped_files
            }
            _ => {
                self.failed += 1;
                &mut report.failed_files
            }
        };
        let mut record = json!({"filePath":path,"fileName":basename(path),"status":status});
        if !msg.is_empty() {
            record["msg"] = json!(msg);
        }
        records.push(record);
        // Many directory entries can be skipped in one scan. Retain every
        // result in the report without alternating the two progress phases.
        let phase = if status == "skipped" {
            "scanning"
        } else {
            "compiling"
        };
        self.send(
            phase,
            msg,
            json!({"filePath":path,"fileName":basename(path),"fileStatus":status,"msg":msg}),
        );
    }
    pub fn complete(&mut self, summary: &Value) {
        self.compiled = summary["loadedFiles"].as_array().map_or(0, Vec::len);
        self.failed = summary["failedFiles"].as_array().map_or(0, Vec::len);
        self.skipped = summary["skippedFiles"].as_array().map_or(0, Vec::len);
        self.total = self.compiled + self.failed + self.skipped;
        let hit = summary["cacheHit"] == true;
        self.send(
            "completed",
            if hit {
                "已从缓存加载 MIB"
            } else {
                "MIB 编译完成"
            },
            json!({"cacheHit":hit}),
        );
    }
}
