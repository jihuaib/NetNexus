//! Fixed parser threads and fixed per-source SQLite writers. A socket has
//! at most one bounded batch outstanding, so TCP applies backpressure even
//! when all sources hash to one writer.
use crate::{
    ingest::{Batch, Client, Parser},
    refresh, sql_trace,
    store::Database,
    Emit,
};
use anyhow::{anyhow, bail, Context, Result};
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

// Each configured slot starts one parser and one SQLite writer.
const THREADS_PER_SLOT: usize = 2;
const WRITER_HASH_HEX_LEN: usize = size_of::<u32>() * crate::topology::HEX_DIGITS_PER_BYTE;
const HASH_RADIX: u32 = 16;
const WORKER_QUEUE_CAPACITY: usize = 32;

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
        let (queue, mut jobs) = mpsc::channel::<Job<T>>(WORKER_QUEUE_CAPACITY);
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
        let waiting = tracing::event_enabled!(tracing::Level::WARN) && self.queue.capacity() == 0;
        if waiting {
            tracing::warn!(
                worker = self.id,
                capacity = self.queue.max_capacity(),
                "BMP 工作队列已满，等待空位"
            );
        }
        self.queue
            .send(Box::new(move |state| {
                let _ = reply.send(f(state));
            }))
            .await
            .map_err(|_| {
                tracing::error!(worker = self.id, "BMP 工作队列已关闭");
                anyhow!("BMP 工作线程不可用")
            })?;
        if waiting {
            tracing::info!(worker = self.id, "BMP 工作队列已恢复接收任务");
        }
        rx.await
            .inspect_err(|_| {
                tracing::error!(worker = self.id, "BMP 工作线程未返回结果");
            })
            .context("BMP 工作线程异常退出")?
    }
}

struct Source {
    token: String,
    remote: SocketAddr,
    db: Connection,
    tracing: bool,
    client: Client,
}

impl Source {
    // Persistent connections stay on their writer thread. Check once per batch
    // so normal ingestion pays no per-statement profiling cost with debug off.
    fn sync_trace(&mut self) {
        if self.tracing != sql_trace::enabled() {
            self.tracing = sql_trace::configure(&self.db);
        }
    }
}

struct Lane {
    active: HashMap<String, Source>,
    store: Database,
    emit: Emit,
}

impl Lane {
    fn apply(&mut self, src: &str, token: &str, remote: SocketAddr, batch: Batch) -> Result<bool> {
        if !self.active.contains_key(src) {
            let db = self.store.catalog.open(src, true)?;
            self.active.insert(
                src.into(),
                Source {
                    token: token.into(),
                    remote,
                    tracing: sql_trace::configure(&db),
                    db,
                    client: Client::default(),
                },
            );
        }
        let live = self.active.get_mut(src).context("缺少 BMP 源")?;
        if live.token != token {
            tracing::warn!(source = src, existing = %live.remote, rejected = %remote, "BMP 拒绝重复源连接");
            bail!("已存在相同 BMP 源的连接");
        }
        live.sync_trace();
        let result = live.client.apply(&live.db, batch, &self.emit);
        // Earlier frames in the batch may have committed before a bad frame.
        live.client.flush(&live.db, &self.emit)?;
        result
    }

    fn close(&mut self, src: &str, token: &str) -> Result<()> {
        if self.active.get(src).is_some_and(|s| s.token == token) {
            let mut live = self.active.remove(src).context("缺少 BMP 源")?;
            live.sync_trace();
            live.client.close(&live.db, &self.emit)?;
        }
        Ok(())
    }

    fn sweep(&mut self, timeout_ms: i64) {
        for (src, source) in &mut self.active {
            source.sync_trace();
            if let Err(error) = refresh::sweep(&source.db, timeout_ms, &self.emit) {
                tracing::error!(source = %src, reason = %crate::failure_reason(&error), "BMP 超时路由清理失败");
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
        let mut threads = Vec::with_capacity(n * THREADS_PER_SLOT);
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
            tracing::error!(%remote, "BMP 工作线程不可用，拒绝客户端连接");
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
                    remote,
                    identity: None,
                });
            }
        }
        tracing::warn!(%remote, limit = self.slots.len(), "BMP 解析线程已满，拒绝客户端连接");
        None
    }

    pub fn sweep(&self, timeout_ms: i64) {
        for writer in &self.writers {
            if let Err(error) = writer
                .queue
                .try_send(Box::new(move |lane| lane.sweep(timeout_ms)))
            {
                tracing::warn!(worker = writer.id, %error, "BMP 本轮路由清理无法入队");
            }
        }
    }

    fn writer_index(&self, src: &str) -> Result<usize> {
        let prefix = src
            .get(..WRITER_HASH_HEX_LEN)
            .context("无效的 BMP 源标识")?;
        Ok(u32::from_str_radix(prefix, HASH_RADIX)? as usize % self.writers.len())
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
                let live = lane.active.get_mut(&src).map(|source| {
                    source.sync_trace();
                    &source.db
                });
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
    pub(super) remote: SocketAddr,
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
        let frame_count = frames.len();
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
        let (parser, mut batch) = parsed.inspect_err(|error| {
            tracing::error!(
                remote = %self.remote,
                worker = self.slot().parser.id,
                reason = %crate::failure_reason(error),
                "BMP 解析任务失败"
            );
            self.pool.store.failure(false);
        })?;
        self.pool.store.record(&mut batch);
        let first = self.identity.is_none();
        if first {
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
        let remote = self.remote;
        let pool = self.pool.clone();
        let writer = &self.pool.writers[id.writer];
        let result = writer
            .call(move |lane| {
                if let Some(record) = pool.slots[index]
                    .record
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_mut()
                {
                    record.phase = Phase::Writing;
                }
                lane.apply(&id.src, &id.token, remote, batch)
            })
            .await;
        self.update(Phase::Reading, 0, retained);
        let done = result.inspect_err(|error| {
            let write = error.is::<rusqlite::Error>() || error.is::<std::io::Error>();
            if write {
                tracing::error!(
                    %remote,
                    source = parser.source(),
                    worker = writer.id,
                    reason = %crate::failure_reason(error),
                    "BMP 数据库写入失败"
                );
            }
            self.pool.store.failure(write)
        })?;
        if first {
            tracing::info!(
                %remote,
                source = parser.source(),
                parser = self.slot().parser.id,
                writer = writer.id,
                "BMP 客户端持久化已就绪"
            );
        }
        tracing::debug!(
            %remote,
            source = parser.source(),
            writer = writer.id,
            frames = frame_count,
            bytes,
            "BMP 批次处理完成"
        );
        Ok((parser, done))
    }

    pub async fn close(&self) {
        self.update(Phase::Closing, 0, 0);
        if let Some(id) = self.identity.clone() {
            if let Err(error) = self.pool.writers[id.writer]
                .call(move |lane| lane.close(&id.src, &id.token))
                .await
            {
                tracing::error!(
                    remote = %self.remote,
                    source = self.identity.as_ref().map(|id| id.src.as_str()),
                    reason = %crate::failure_reason(&error),
                    "BMP 客户端关闭时持久化失败"
                );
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
