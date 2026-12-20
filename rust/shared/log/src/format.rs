//! Keep each event in a single record. Callers log metadata, never request/packet bodies.
use std::{
    fmt::{self, Write},
    path::Path,
    sync::Mutex,
    thread::{self, ThreadId},
};
use tracing::{
    field::{Field, Visit},
    Event, Level,
};

// A blocking reader thread can be retired and replaced by Tokio. Reuse its
// file slot after it exits so the number of SQL log groups follows concurrent
// readers/writers, not the total number of threads ever created. Each record
// still identifies the actual thread.
pub(super) fn sql_slot() -> usize {
    static SLOTS: Mutex<Vec<bool>> = Mutex::new(Vec::new());
    struct Slot(usize);
    impl Drop for Slot {
        fn drop(&mut self) {
            SLOTS.lock().unwrap_or_else(|e| e.into_inner())[self.0] = false;
        }
    }
    thread_local! {
        static SLOT: Slot = {
            let mut slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
            let index = slots.iter().position(|&used| !used).unwrap_or(slots.len());
            if index == slots.len() {
                slots.push(true);
            } else {
                slots[index] = true;
            }
            Slot(index)
        };
    }
    SLOT.with(|slot| slot.0 + 1)
}

fn thread_id(id: ThreadId) -> String {
    // ThreadId's integer accessor is unstable. Only use its numeric part in paths.
    format!("{id:?}")
        .chars()
        .filter(char::is_ascii_digit)
        .collect()
}

pub(super) fn line(name: &str, pid: u32, level: Level, message: &str) -> String {
    let now = chrono::Local::now();
    let current = thread::current();
    let thread = thread_id(current.id());
    let time = now.format("%Y-%m-%d %H:%M:%S%.3f");
    let message = message.replace(['\r', '\n'], " ");
    format!("[{time}] [{level}] [{name}:{pid}] [thread-{thread}] {message}\n")
}

pub(super) fn event_line(name: &str, event: &Event<'_>) -> String {
    let meta = event.metadata();
    let file = meta
        .file()
        .and_then(|p| Path::new(p).file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("?");
    let mut fields = Fields(format!(
        "{} ({file}:{})",
        meta.module_path().unwrap_or(meta.target()),
        meta.line().unwrap_or(0)
    ));
    event.record(&mut fields);
    line(name, std::process::id(), *meta.level(), &fields.0)
}

pub(super) fn sensitive(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "secret",
        "token",
        "authorization",
        "bearer ",
        "access_code",
        "accesscode",
        "credential",
        "cookie",
        "private_key",
        "privatekey",
        "private key",
        "api_key",
        "apikey",
        "authkey",
        "密钥",
        "密码",
        "访问码",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

struct Fields(String);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let key = field.name();
        if sensitive(key) {
            let _ = write!(self.0, " {key}=[redacted]");
        } else if key == "message" {
            let _ = write!(self.0, " {value:?}");
        } else {
            let _ = write!(self.0, " {key}={value:?}");
        }
    }
}
