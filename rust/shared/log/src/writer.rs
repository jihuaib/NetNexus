//! A single disk writer owns all file handles in this process. The producers
//! only hold the queue lock while appending, never during disk I/O.
use crate::{rotation::Files, FileSettings};
use std::{
    io::{self, IsTerminal, Write},
    mem,
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread,
    time::Duration,
};

const MAX_RECORDS: usize = 4096;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const FLUSH_LIMIT: Duration = Duration::from_secs(2);

struct Queue {
    records: Vec<(PathBuf, String)>,
    bytes: usize,
    settings: FileSettings,
    dropped: u64,
    requested: u64,
    flushed: u64,
    writing: usize,
    closed: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
    drained: Condvar,
}

pub(crate) struct Writer(Arc<Shared>);

struct Worker(Arc<Shared>);

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Writer {
    pub(crate) fn new(directory: PathBuf, settings: FileSettings) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                records: Vec::new(),
                bytes: 0,
                settings,
                dropped: 0,
                requested: 0,
                flushed: 0,
                writing: 0,
                closed: false,
            }),
            ready: Condvar::new(),
            drained: Condvar::new(),
        });
        let worker = Worker(shared.clone());
        let _ = thread::Builder::new()
            .name("netnexus-log".into())
            .spawn(move || worker.run(directory, settings));
        Self(shared)
    }

    pub(crate) fn write(&self, relative: PathBuf, line: String) {
        let mut q = self.0.lock();
        let bytes = line.capacity().saturating_add(relative.capacity());
        // Allow one oversized record in an empty batch, without splitting it.
        if q.closed
            || q.records.len() >= MAX_RECORDS
            || (!q.records.is_empty() && q.bytes.saturating_add(bytes) > MAX_BYTES)
        {
            q.dropped += 1;
            return;
        }
        q.bytes += bytes;
        q.records.push((relative, line));
        if q.records.len() == 1 {
            self.0.ready.notify_one();
        }
    }

    pub(crate) fn update(&self, settings: FileSettings) {
        // A full record queue must never lose a change in retention policy.
        self.0.lock().settings = settings;
        self.0.ready.notify_one();
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.0.lock().dropped
    }

    pub(crate) fn flush(&self) {
        self.drain(false);
    }

    fn drain(&self, close: bool) {
        let mut q = self.0.lock();
        if q.closed {
            return;
        }
        q.closed = close;
        if close && q.requested != q.flushed {
            // A previous explicit flush has already used its time budget.
            self.0.ready.notify_one();
            return;
        }
        q.requested += 1;
        let request = q.requested;
        self.0.ready.notify_one();
        // File writes use unbuffered File::write_all. Completion of this
        // batch is sufficient, even if producers keep adding more records.
        let _ = self
            .0
            .drained
            .wait_timeout_while(q, FLUSH_LIMIT, |q| q.flushed < request);
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.drain(true);
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // This guard also runs if thread creation failed or the worker panicked.
        let mut q = self.0.lock();
        q.closed = true;
        q.dropped += (q.records.len() + q.writing) as u64;
        q.records.clear();
        q.flushed = q.requested;
        self.0.drained.notify_all();
    }
}

impl Worker {
    fn run(&self, directory: PathBuf, mut settings: FileSettings) {
        let shared = &self.0;
        let console = io::stderr().is_terminal();
        let mut files = Files::new(directory, settings);
        let mut batch = Vec::new();
        loop {
            let mut q = shared
                .ready
                .wait_while(shared.lock(), |q| {
                    !q.closed
                        && q.records.is_empty()
                        && q.requested == q.flushed
                        && q.settings == settings
                })
                .unwrap_or_else(|e| e.into_inner());
            mem::swap(&mut q.records, &mut batch);
            q.bytes = 0;
            q.writing = batch.len();
            let (next, request, closed) = (q.settings, q.requested, q.closed);
            drop(q);

            if next != settings {
                settings = next;
                files.update(settings);
            }
            let mut dropped = 0;
            for (relative, line) in batch.drain(..) {
                if console && relative == std::path::Path::new("main.log") {
                    let _ = io::stderr().write_all(line.as_bytes());
                }
                if files.append(relative, line.as_bytes()).is_err() {
                    dropped += 1;
                }
            }
            let mut q = shared.lock();
            q.writing = 0;
            q.dropped += dropped;
            if request != q.flushed {
                q.flushed = request;
                shared.drained.notify_all();
            }
            if closed {
                return;
            }
        }
    }
}
