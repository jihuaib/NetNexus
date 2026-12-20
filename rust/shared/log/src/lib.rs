//! Instance-local runtime diagnostics shared by the two executables and their protocol workers.
mod config;
mod format;
mod rotation;
mod writer;

pub use config::{FileSettings, LogLevel, LogSettings};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc, RwLock,
    },
    thread::{self, ThreadId},
};
use tracing::{subscriber::Interest, Event, Level, Metadata, Subscriber};
use tracing_subscriber::{layer::Context, prelude::*, Layer};
use writer::Writer;

const SQL: &str = "netnexus_sqlite";

struct Inner {
    name: String,
    initial_thread: ThreadId,
    settings: RwLock<LogSettings>,
    // Don't take the settings lock for each packet on every worker thread.
    level: AtomicU8,
    writer: Writer,
}

/// One owner per process. Clones share the same dynamic filter and single file writer.
#[derive(Clone)]
pub struct Logger(Arc<Inner>);

/// Look up this process's subscriber without retaining a second global log configuration.
pub fn process_logger() -> Option<Logger> {
    tracing::dispatcher::get_default(|dispatch| dispatch.downcast_ref::<Logger>().cloned())
}

impl Logger {
    pub fn main(directory: PathBuf) -> Self {
        Self::new(directory, "main".into(), LogSettings::default())
    }

    pub fn protocol(directory: PathBuf, protocol: &'static str, settings: LogSettings) -> Self {
        Self::new(
            directory,
            format!("protocol-{}", suffix(protocol)),
            settings,
        )
    }

    fn new(directory: PathBuf, name: String, settings: LogSettings) -> Self {
        Self(Arc::new(Inner {
            name,
            settings: RwLock::new(settings),
            level: AtomicU8::new(settings.log_level as u8),
            initial_thread: thread::current().id(),
            writer: Writer::new(directory, settings.files),
        }))
    }

    /// Only executable entry points own the global subscriber. Library users keep theirs.
    pub fn install(&self) {
        let subscriber = tracing_subscriber::registry().with(self.clone());
        if tracing::subscriber::set_global_default(subscriber).is_err() {
            eprintln!("运行日志订阅器已被占用");
        }
    }

    pub fn settings(&self) -> LogSettings {
        *self.0.settings.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn update(&self, settings: LogSettings) {
        let mut current = self.0.settings.write().unwrap_or_else(|e| e.into_inner());
        if current.files != settings.files {
            self.0.writer.update(settings.files);
        }
        *current = settings;
        self.0
            .level
            .store(settings.log_level as u8, Ordering::Relaxed);
    }

    fn allows(&self, level: Level) -> bool {
        let threshold = match level {
            Level::ERROR => LogLevel::Error,
            Level::WARN => LogLevel::Warn,
            Level::INFO => LogLevel::Info,
            Level::DEBUG => LogLevel::Debug,
            Level::TRACE => return false,
        };
        self.0.level.load(Ordering::Relaxed) >= threshold as u8
    }

    pub fn flush(&self) {
        self.0.writer.flush();
    }

    pub fn dropped(&self) -> u64 {
        self.0.writer.dropped()
    }

    /// Native diagnostics bypass tracing. Never forward them back to the worker's stdout.
    pub fn stderr(&self, protocol: &'static str, pid: u32, message: &str) {
        if self.allows(Level::ERROR) {
            let name = format!("protocol-{}-output", suffix(protocol));
            let message = if format::sensitive(message) {
                "[redacted]"
            } else {
                message
            };
            let line = format::line(&name, pid, Level::ERROR, message);
            self.0.writer.write(format!("{name}.log").into(), line);
        }
    }
}

fn suffix(protocol: &str) -> &str {
    if !protocol.is_empty()
        && protocol
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        protocol
    } else {
        "unknown"
    }
}

impl<S: Subscriber> Layer<S> for Logger {
    fn register_callsite(&self, meta: &'static Metadata<'static>) -> Interest {
        // Never enable transport/library dumps (headers, frames, credentials) at debug.
        // Recheck accepted events on every call, including sites first seen while off.
        if meta.is_event() && meta.target().starts_with("netnexus_") {
            Interest::sometimes()
        } else {
            Interest::never()
        }
    }

    fn enabled(&self, meta: &Metadata<'_>, _: Context<'_, S>) -> bool {
        meta.is_event() && meta.target().starts_with("netnexus_") && self.allows(*meta.level())
    }

    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let meta = event.metadata();
        let target = &self.0.name;
        let relative = if meta.target() == SQL {
            if !self.allows(Level::DEBUG) {
                return;
            }
            let id = thread::current().id();
            let thread = if id == self.0.initial_thread {
                "main".to_owned()
            } else {
                format!("worker-{}", format::sql_slot())
            };
            format!("sqlite/{target}-{thread}.log")
        } else {
            format!("{target}.log")
        };
        self.0
            .writer
            .write(relative.into(), format::event_line(target, event));
    }
}
