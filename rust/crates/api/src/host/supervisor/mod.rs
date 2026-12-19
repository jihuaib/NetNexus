//! One registry per host. Only the host can spawn, inspect or reap a worker.
pub(super) mod bmp_reader;
mod client;
mod events;
mod listeners;
mod process;
pub(super) mod routing;
pub(super) mod sockets;

use self::process::Worker;
use crate::{
    shared::{
        process::{KINDS, ROUTING_RUNTIME},
        Kind,
    },
    PROCESS_HOST,
};
use netnexus_core::Runtime;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock, Weak,
    },
};

struct Instance {
    directory: PathBuf,
    syslog_loopback: bool,
    transfer_loopback: bool,
    stopping: AtomicBool,
    runtime: OnceLock<Weak<Runtime>>,
}

pub(super) struct Workers {
    instance: Arc<Instance>,
    entries: [Worker; KINDS.len()],
    bgp: routing::Owner,
    bmp: routing::Owner,
}

// Workers::get indexes the registry by the Kind discriminant.
const _: () = {
    let mut index = 0;
    while index < KINDS.len() {
        assert!(
            KINDS[index] as usize == index,
            "worker registry out of order"
        );
        index += 1;
    }
};

impl Workers {
    pub(super) fn for_instance(
        directory: &Path,
        syslog_loopback: bool,
        transfer_loopback: bool,
    ) -> Option<Arc<Self>> {
        if !PROCESS_HOST.load(Ordering::Acquire) {
            return None;
        }
        let instance = Arc::new(Instance {
            directory: directory.to_owned(),
            syslog_loopback,
            transfer_loopback,
            stopping: AtomicBool::new(false),
            runtime: OnceLock::new(),
        });
        Some(Arc::new(Self {
            bgp: routing::Owner::default(),
            bmp: routing::Owner::default(),
            entries: KINDS.map(|kind| Worker::new(kind, instance.clone())),
            instance,
        }))
    }

    pub(super) fn attach(&self, state: &Arc<Runtime>) {
        self.instance
            .runtime
            .set(Arc::downgrade(state))
            .expect("worker host already attached");
    }

    pub(super) fn get(&self, kind: Kind) -> &Worker {
        &self.entries[kind as usize]
    }

    pub(super) async fn running(&self) -> bool {
        // Socket tools may stay idle after a connection closes.
        if [Kind::Ftp, Kind::Tftp, Kind::Syslog]
            .into_iter()
            .any(|kind| self.get(kind).pid().is_some())
        {
            return true;
        }
        for kind in [Kind::Bgp, Kind::Bmp] {
            let worker = self.get(kind);
            if worker.pid().is_some()
                && worker
                    .json(axum::http::Method::GET, ROUTING_RUNTIME, Value::Null)
                    .await
                    .is_ok_and(|v| v["running"] == true)
            {
                return true;
            }
        }
        sockets::running(self).await
    }
}
