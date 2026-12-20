//! One cache per running service. Listeners own the tasks, and each socket
//! has one reader and one ordered response stream for all query types.
#[cfg(test)]
mod ci_rtr;
mod clients;
mod history;
mod session;
mod snapshot;
pub(crate) mod wire;

use crate::store::{model::Delta, Store};
use clients::{Clients, Emit};
use history::{History, HISTORY_ENTRIES};
use serde_json::Value;
use snapshot::Snapshots;
use std::{
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{io::AsyncWriteExt, net::TcpStream, sync::broadcast, time::timeout};
use tokio_util::sync::CancellationToken;
pub(crate) use wire::{V0, V1, V2};

const REFRESH_SECONDS: u32 = 3600;
const RETRY_SECONDS: u32 = 600;
const EXPIRE_SECONDS: u32 = 7200;
const INTERVALS_SECONDS: [u32; 3] = [REFRESH_SECONDS, RETRY_SECONDS, EXPIRE_SECONDS];
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
const WRITE_CHUNK_BYTES: usize = 1024 * 1024;

pub(crate) struct Cache {
    store: Store,
    max_version: u8,
    legacy_aspa: bool,
    snapshots: Snapshots,
    clients: Clients,
    history: Mutex<History>,
    updates: broadcast::Sender<u32>,
}

impl Cache {
    pub fn new(store: Store, serial: u32, config: &Value, emit: Emit) -> Arc<Self> {
        Arc::new(Self {
            store,
            max_version: config["maxProtocolVersion"].as_u64().unwrap_or(V2.into()) as u8,
            legacy_aspa: config["aspaFormat"] == "legacy",
            snapshots: Snapshots::new(config),
            clients: Clients::new(emit),
            history: Mutex::new(History::new(serial)),
            updates: broadcast::channel(HISTORY_ENTRIES).0,
        })
    }

    pub fn clients(&self) -> Vec<Value> {
        self.clients.list()
    }

    /// Called by the serialized writer after commit. A missing delta marks
    /// the new serial as the baseline for subsequent incremental queries.
    pub fn publish(&self, serial: u32, delta: Option<Delta>) -> bool {
        let mut history = self.history.lock().unwrap();
        let previous = history.serial;
        let invalidated = history.publish(serial, delta);
        if previous != history.serial {
            let _ = self.updates.send(history.serial);
            tracing::info!(previous, serial, invalidated, "RPKI 数据集更新");
        }
        invalidated
    }

    pub async fn wait_snapshots(&self) {
        self.snapshots.wait_idle().await;
    }

    pub async fn serve(
        self: Arc<Self>,
        mut stream: TcpStream,
        auth_type: String,
        profile: Option<Value>,
        cancel: CancellationToken,
    ) {
        let (Ok(local), Ok(remote)) = (stream.local_addr(), stream.peer_addr()) else {
            return;
        };
        let _ = stream.set_nodelay(true);
        let registration =
            self.clients
                .register(local, remote, &auth_type, profile.as_ref(), cancel);
        tracing::info!(%remote, %local, authentication = %auth_type, "RPKI 客户端连接");
        let shutdown = tokio::select! {
            biased;
            _ = registration.cancel.cancelled() => true,
            result = self.session(&mut stream, &registration) => {
                if let Err(error) = result {
                    if error.kind() != io::ErrorKind::UnexpectedEof {
                        tracing::warn!(%remote, reason = ?error.kind(), "RPKI 会话终止");
                    }
                }
                false
            },
        };
        drop(registration);
        let _ = stream.shutdown().await;
        if shutdown {
            // Send FIN first and allow peers to close before releasing a socket
            // that may still have unread pipelined queries.
            let _ = timeout(
                CLOSE_TIMEOUT,
                tokio::io::copy(&mut stream, &mut tokio::io::sink()),
            )
            .await;
        }
        tracing::info!(%remote, "RPKI 客户端断开");
    }
}
