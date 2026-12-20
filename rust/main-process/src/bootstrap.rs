//! Dispatch the executable before initializing desktop or server resources.
use netnexus_contracts::process::{KINDS, WORKER_FLAG};
use std::{
    env,
    sync::atomic::{AtomicBool, Ordering},
};

const INVALID_WORKER_ARGUMENTS: i32 = 2;

static PROCESS_HOST: AtomicBool = AtomicBool::new(false);

pub(super) fn is_process_host() -> bool {
    PROCESS_HOST.load(Ordering::Acquire)
}

/// Call before starting the app runtime or the desktop single-instance plugin.
/// Library embedders which do not own their executable's entry point can
/// continue to use the in-process service.
pub fn init_process_host() {
    let mut args = env::args_os().skip(1);
    if args.next().as_deref() != Some(WORKER_FLAG.as_ref()) {
        PROCESS_HOST.store(true, Ordering::Release);
        return;
    }
    let kind = args
        .next()
        .and_then(|name| KINDS.into_iter().find(|k| k.name() == name));
    let Some(kind) = kind.filter(|_| args.next().is_none()) else {
        std::process::exit(INVALID_WORKER_ARGUMENTS);
    };
    netnexus_sub_process::run(kind)
}
