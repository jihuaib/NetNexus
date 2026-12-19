//! Fixed parser threads and fixed per-source SQLite writers. A socket has
//! at most one bounded batch outstanding, so TCP applies backpressure even
//! when all sources hash to one writer.
use crate::{
    ingest::{Batch, Client, Parser},
    refresh,
    store::Database,
    Emit,
};
use anyhow::{anyhow, ensure, Context, Result};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    thread,
};
use tokio::sync::{mpsc, oneshot, RwLock};

type Job<T> = Box<dyn FnOnce(&mut T) + Send>;
pub(super) type Threads = Vec<thread::JoinHandle<()>>;

struct Worker<T> {
    id: u64,
    queue: mpsc::Sender<Job<T>>,
}

impl<T: Send + 'static> Worker<T> {
    fn start(kind: &str, mut state: T, threads: &mut Threads) -> Result<Self> {
        // Stable numeric worker IDs for the lifetime of this process, like
        // the Electron worker pool. These are not native OS thread handles.
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let (queue, mut jobs) = mpsc::channel::<Job<T>>(32);
        let runtime = tokio::runtime::Handle::current();
        let handle = thread::Builder::new()
            .name(format!("bmp-{kind}-{id}"))
            .spawn(move || {
                let _guard = runtime.enter();
                while let Some(job) = jobs.blocking_recv() {
                    job(&mut state);
                }
            })?;
        threads.push(handle);
        Ok(Self { id, queue })
    }

    async fn call<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut T) -> Result<R> + Send + 'static,
    ) -> Result<R> {
        let (reply, rx) = oneshot::channel();
        self.queue
            .send(Box::new(move |state| {
                let _ = reply.send(f(state));
            }))
            .await
            .map_err(|_| anyhow!("BMP 工作线程不可用"))?;
        rx.await.context("BMP 工作线程异常退出")?
    }
}

struct Source {
    token: String,
    db: Connection,
    client: Client,
}

struct Lane {
    active: HashMap<String, Source>,
    store: Database,
    emit: Emit,
}

impl Lane {
    fn apply(&mut self, src: &str, token: &str, batch: Batch) -> Result<bool> {
        if !self.active.contains_key(src) {
            let db = self.store.catalog.open(src, true)?;
            self.active.insert(
                src.into(),
                Source {
                    token: token.into(),
                    db,
                    client: Client::default(),
                },
            );
        }
        let live = self.active.get_mut(src).context("缺少 BMP 源")?;
        ensure!(live.token == token, "已存在相同 BMP 源的连接");
        let result = live.client.apply(&live.db, batch, &self.emit);
        // Earlier frames in the batch may have committed before a bad frame.
        live.client.flush(&live.db, &self.emit)?;
        result
    }

    fn close(&mut self, src: &str, token: &str) -> Result<()> {
        if self.active.get(src).is_some_and(|s| s.token == token) {
            let mut live = self.active.remove(src).context("缺少 BMP 源")?;
            live.client.close(&live.db, &self.emit)?;
        }
        Ok(())
    }

    fn sweep(&mut self, timeout_ms: i64) {
        for source in self.active.values() {
            if refresh::sweep(&source.db, timeout_ms, &self.emit).is_err() {
                self.store.failure(true);
            }
        }
    }
}

#[derive(Default, Clone, Copy)]
enum Phase {
    #[default]
    Reading,
    Parsing,
    Queued,
    Writing,
    Closing,
}
struct Record {
    remote: SocketAddr,
    identity: Option<Arc<Identity>>,
    phase: Phase,
    pending: usize,
    retained: usize,
}

struct Identity {
    src: String,
    token: String,
    writer: usize,
}

struct Slot {
    parser: Worker<()>,
    record: Mutex<Option<Record>>,
}

pub(super) struct Pool {
    slots: Vec<Slot>,
    writers: Vec<Worker<Lane>>,
    store: Database,
    // Deletion fences pending first frames whose source is not known yet.
    // All ordinary ingest tasks take shared permits, never an exclusive lock.
    fence: RwLock<()>,
}

impl Pool {
    pub fn new(n: usize, store: Database, emit: Emit) -> Result<(Arc<Self>, Threads)> {
        let mut threads = Vec::with_capacity(n * 2);
        let mut slots = Vec::with_capacity(n);
        let mut writers = Vec::with_capacity(n);
        for _ in 0..n {
            slots.push(Slot {
                parser: Worker::start("parse", (), &mut threads)?,
                record: Mutex::new(None),
            });
            let lane = Lane {
                active: HashMap::new(),
                store: store.clone(),
                emit: emit.clone(),
            };
            writers.push(Worker::start("write", lane, &mut threads)?);
        }
        Ok((
            Arc::new(Self {
                slots,
                writers,
                store,
                fence: RwLock::new(()),
            }),
            threads,
        ))
    }

    pub fn reserve(self: &Arc<Self>, remote: SocketAddr) -> Option<Lease> {
        if self.writers.iter().any(|w| w.queue.is_closed())
            || self.slots.iter().any(|slot| slot.parser.queue.is_closed())
        {
            return None;
        }
        for (index, slot) in self.slots.iter().enumerate() {
            let mut record = slot.record.lock().unwrap_or_else(|e| e.into_inner());
            if record.is_none() && !slot.parser.queue.is_closed() {
                *record = Some(Record {
                    remote,
                    identity: None,
                    phase: Phase::Reading,
                    pending: 0,
                    retained: 0,
                });
                return Some(Lease {
                    pool: self.clone(),
                    index,
                    identity: None,
                });
            }
        }
        None
    }

    pub fn sweep(&self, timeout_ms: i64) {
        for writer in &self.writers {
            let _ = writer
                .queue
                .try_send(Box::new(move |lane| lane.sweep(timeout_ms)));
        }
    }

    fn writer_index(&self, src: &str) -> Result<usize> {
        let prefix = src.get(..8).context("无效的 BMP 源标识")?;
        Ok(u32::from_str_radix(prefix, 16)? as usize % self.writers.len())
    }

    pub async fn mutate(&self, method: String, args: Vec<Value>) -> Result<Value> {
        if method == "deleteClientData" {
            // Fence already accepted first frames, including those with an
            // unknown identity. Do not block unrelated writers during deletion.
            // The source lane serializes subsequent reconnects and rechecks
            // ownership when the deletion reaches the front of its queue.
            drop(self.fence.write().await);
        }
        let store = self.store.clone();
        let first = args.first().cloned().unwrap_or_default();
        let src = tokio::task::spawn_blocking(move || store.mutation_source(&first)).await??;
        let index = self.writer_index(&src)?;
        self.writers[index]
            .call(move |lane| {
                let live = lane.active.get(&src).map(|s| &s.db);
                lane.store.mutate(live, &src, &method, &args, &lane.emit)
            })
            .await
    }

    pub fn status(&self) -> Value {
        let mut clients = Vec::new();
        let mut retained = 0;
        let mut queue = 0;
        let mut queued = 0;
        let mut writing = 0;
        let mut ingest = Vec::new();
        let writers = self
            .writers
            .iter()
            .filter(|w| !w.queue.is_closed())
            .map(|w| w.id)
            .collect::<Vec<_>>();
        for (slot_index, slot) in self.slots.iter().enumerate() {
            if !slot.parser.queue.is_closed() {
                ingest.push(slot.parser.id);
            }
            let guard = slot.record.lock().unwrap_or_else(|e| e.into_inner());
            let Some(record) = guard.as_ref() else {
                continue;
            };
            retained += record.retained;
            match record.phase {
                Phase::Queued => {
                    queue += 1;
                    queued += record.pending;
                }
                Phase::Writing => writing += record.pending,
                _ => {}
            }
            let identity = record.identity.as_deref();
            clients.push(json!({"slot":slot_index,"threadId":slot.parser.id,"pendingBytes":record.pending,
                "retainedBufferBytes":record.retained,"closing":matches!(record.phase,Phase::Closing),
                "persistentSourceId":identity.map(|i|&i.src),"persistentConnectionId":identity.map(|i|&i.token),
                "writerIndex":identity.map(|i|i.writer),"writerThreadId":identity.map(|i|self.writers[i.writer].id),
                "remoteIp":record.remote.ip(),"remotePort":record.remote.port()}));
        }
        json!({"ingestWorkerCount":ingest.len(),"writerWorkerCount":writers.len(),
            "ingestThreadIds":ingest,"writerThreadIds":writers,"clientLimit":self.slots.len(),
            "activeClientCount":clients.len(),"acceptingClients":clients.len()<ingest.len() && ingest.len()==self.slots.len() && writers.len()==self.writers.len(),
            "clientThreads":clients,"retainedBufferBytes":retained,"retainedBufferLimitBytes":self.slots.len()*(super::MAX_FRAME + super::READ_BUFFER),
            "watermark":{"queueLength":queue,"queueBytes":queued,"inFlightBytes":writing,
                "bufferedBytes":queued+writing,"paused":queue>0,"failed":false}})
    }
}

pub(super) struct Lease {
    pool: Arc<Pool>,
    index: usize,
    identity: Option<Arc<Identity>>,
}

impl Lease {
    fn slot(&self) -> &Slot {
        &self.pool.slots[self.index]
    }

    fn update(&self, phase: Phase, pending: usize, retained: usize) {
        if let Some(record) = self
            .slot()
            .record
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            record.phase = phase;
            record.pending = pending;
            record.retained = retained;
            record.identity = self.identity.clone();
        }
    }

    pub fn retained(&self, bytes: usize) {
        self.update(Phase::Reading, 0, bytes);
    }

    pub fn initiated(&self) -> bool {
        self.identity.is_some()
    }

    pub async fn process(
        &mut self,
        mut parser: Parser,
        frames: Vec<Vec<u8>>,
        retained: usize,
    ) -> Result<(Parser, bool)> {
        let bytes = frames.iter().map(Vec::len).sum();
        // Once the source is known, its lane owns the live connection and
        // cannot delete it before its matching close.
        let _guard = if self.identity.is_none() {
            Some(self.pool.fence.read().await)
        } else {
            None
        };
        self.update(Phase::Parsing, bytes, retained);
        let parsed = self
            .slot()
            .parser
            .call(move |_| {
                let batch = parser.parse(frames)?;
                Ok((parser, batch))
            })
            .await;
        let (parser, mut batch) = parsed.inspect_err(|_| self.pool.store.failure(false))?;
        self.pool.store.record(&mut batch);
        if self.identity.is_none() {
            let Some(src) = parser.source() else {
                self.update(Phase::Reading, 0, retained);
                return Ok((parser, false));
            };
            self.identity = Some(Arc::new(Identity {
                src: src.into(),
                token: parser.connection().context("缺少 BMP 连接标识")?.into(),
                writer: self.pool.writer_index(src)?,
            }));
        }
        let id = self.identity.clone().context("缺少 BMP 源")?;
        self.update(Phase::Queued, bytes, retained);
        let index = self.index;
        let pool = self.pool.clone();
        let result = self.pool.writers[id.writer]
            .call(move |lane| {
                if let Some(record) = pool.slots[index]
                    .record
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_mut()
                {
                    record.phase = Phase::Writing;
                }
                lane.apply(&id.src, &id.token, batch)
            })
            .await;
        self.update(Phase::Reading, 0, retained);
        let done = result.inspect_err(|error| {
            self.pool
                .store
                .failure(error.is::<rusqlite::Error>() || error.is::<std::io::Error>())
        })?;
        Ok((parser, done))
    }

    pub async fn close(&self) {
        self.update(Phase::Closing, 0, 0);
        if let Some(id) = self.identity.clone() {
            if self.pool.writers[id.writer]
                .call(move |lane| lane.close(&id.src, &id.token))
                .await
                .is_err()
            {
                self.pool.store.failure(true);
            }
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        *self.slot().record.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}
