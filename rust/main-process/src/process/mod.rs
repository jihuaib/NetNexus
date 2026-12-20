//! One registry per host. Only the host can spawn, inspect or reap a worker.
mod events;
mod worker;

use netnexus_contracts::{process::KINDS, Kind};
use netnexus_core::Runtime;
use netnexus_log::Logger;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock, Weak,
    },
};
pub(super) use worker::Worker;

struct Instance {
    directory: PathBuf,
    logger: Logger,
    syslog_loopback: bool,
    transfer_loopback: bool,
    services_loopback: bool,
    stopping: AtomicBool,
    runtime: OnceLock<Weak<Runtime>>,
}

pub(super) struct Registry {
    instance: Arc<Instance>,
    entries: [Worker; KINDS.len()],
}

// Registry::get indexes the registry by the Kind discriminant.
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

impl Registry {
    pub(super) fn for_instance(
        directory: &Path,
        syslog_loopback: bool,
        transfer_loopback: bool,
        services_loopback: bool,
        logger: Logger,
    ) -> Self {
        let instance = Arc::new(Instance {
            directory: directory.to_owned(),
            logger,
            syslog_loopback,
            transfer_loopback,
            services_loopback,
            stopping: AtomicBool::new(false),
            runtime: OnceLock::new(),
        });
        Self {
            entries: KINDS.map(|kind| Worker::new(kind, instance.clone())),
            instance,
        }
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

    pub(super) fn pids(&self) -> Vec<(u32, String)> {
        self.entries
            .iter()
            .filter_map(|w| Some((w.pid()?, w.kind.label())))
            .collect()
    }

    pub(super) async fn sync_logging(&self) -> anyhow::Result<()> {
        // One failed child must not cancel updates to the others.
        futures_util::future::join_all(self.entries.iter().map(Worker::sync_logging))
            .await
            .into_iter()
            .collect()
    }

    pub(super) fn resync(&self) {
        if let Some(runtime) = self.instance.runtime.get().and_then(Weak::upgrade) {
            runtime.resync();
        }
    }

    pub(super) async fn shutdown(&self) {
        self.instance.stopping.store(true, Ordering::Release);
        futures_util::future::join_all(self.entries.iter().map(Worker::close)).await;
    }
}
