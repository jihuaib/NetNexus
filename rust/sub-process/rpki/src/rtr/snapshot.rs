use super::{
    history::newer,
    wire::{self, Action, Encoder, ErrorCode},
    Cache, WRITE_CHUNK_BYTES,
};
use crate::store::Store;
use serde_json::Value;
use std::{io, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    sync::{mpsc, Semaphore},
    time::timeout,
};

const DEFAULT_SNAPSHOTS: u32 = 4;
const MAX_SNAPSHOTS: u32 = 16;
const DEFAULT_TIMEOUT_MS: u64 = 120_000;
const MIN_TIMEOUT_MS: u64 = 1_000;
const MAX_TIMEOUT_MS: u64 = 600_000;
const BUFFERED_CHUNKS: usize = 1;

pub(super) struct Snapshots {
    limit: u32,
    slots: Arc<Semaphore>,
    timeout: Duration,
}

impl Snapshots {
    pub fn new(config: &Value) -> Self {
        let limit = config["maxConcurrentSnapshots"]
            .as_u64()
            .filter(|&n| n > 0)
            .unwrap_or(DEFAULT_SNAPSHOTS.into())
            .min(MAX_SNAPSHOTS.into()) as u32;
        let millis = config["resetSnapshotTimeoutMs"]
            .as_u64()
            .filter(|&n| n > 0)
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
        Self {
            limit,
            slots: Arc::new(Semaphore::new(limit as usize)),
            timeout: Duration::from_millis(millis),
        }
    }

    pub async fn wait_idle(&self) {
        let _all_slots = self.slots.acquire_many(self.limit).await;
    }
}

impl Cache {
    pub(super) async fn reset(
        &self,
        writer: &mut (impl AsyncWrite + Unpin),
        encoder: Encoder,
    ) -> io::Result<Option<u32>> {
        let Ok(slot) = self.snapshots.slots.clone().try_acquire_owned() else {
            tracing::warn!(limit = self.snapshots.limit, "RPKI 并发快照已达到上限");
            writer
                .write_all(&wire::error(encoder.version, ErrorCode::Internal))
                .await?;
            return Ok(None);
        };
        let (tx, mut rx) = mpsc::channel(BUFFERED_CHUNKS);
        let store = self.store.clone();
        // Cancellation drops rx, unblocking even a producer waiting on a full
        // channel. Keep the slot until both the database and the socket finish.
        let slot = Arc::new(slot);
        let reader_slot = slot.clone();
        let reader = tokio::task::spawn_blocking(move || {
            let _slot = reader_slot;
            read_snapshot(store, encoder, tx)
        });
        let stream = async {
            while let Some(chunk) = rx.recv().await {
                writer.write_all(&chunk).await?;
            }
            let Ok(Ok(serial)) = reader.await else {
                tracing::error!("RPKI 读取 SQLite 快照失败");
                writer
                    .write_all(&wire::error(encoder.version, ErrorCode::Internal))
                    .await?;
                return Ok(None);
            };
            // A read may observe a just-committed SQLite serial before the writer
            // publishes it. Never expose an End of Data ahead of replay history.
            let mut published = self.updates.subscribe();
            while newer(serial, self.history.lock().unwrap().serial) {
                let _ = published.recv().await;
            }
            writer.write_all(&encoder.end_of_data(serial)).await?;
            Ok(Some(serial))
        };
        timeout(self.snapshots.timeout, stream).await.map_err(|_| {
            tracing::warn!(
                timeout_ms = self.snapshots.timeout.as_millis(),
                "RPKI 全量响应超时，断开慢客户端"
            );
            io::ErrorKind::TimedOut
        })?
    }
}

fn read_snapshot(store: Store, encoder: Encoder, tx: mpsc::Sender<Vec<u8>>) -> Result<u32, String> {
    let mut snapshot = store.snapshot()?;
    let send = |chunk| {
        tx.blocking_send(chunk)
            .map_err(|_| "RPKI 会话已关闭".to_string())
    };
    send(encoder.cache_response())?;
    let mut count = 0;
    let mut chunk = Vec::new();
    while !tx.is_closed() {
        let records = snapshot.next_batch(encoder.version)?;
        if records.is_empty() {
            break;
        }
        count += records.len();
        for record in records {
            encoder.record(&mut chunk, &record, Action::Announce)?;
            if chunk.len() >= WRITE_CHUNK_BYTES {
                send(std::mem::take(&mut chunk))?;
            }
        }
    }
    if !chunk.is_empty() {
        send(chunk)?;
    }
    tracing::debug!(count, serial = snapshot.serial, "RPKI 全量快照读取结束");
    Ok(snapshot.serial)
}
