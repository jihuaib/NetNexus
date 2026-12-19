//! Entry points shared by the desktop and headless executables.
//! The host serves the management API. A worker starts only its assigned protocol.
// Keep the original library entry point for applications and embedders.
#[path = "../../../main-process/src/mod.rs"]
mod main_process;

pub use main_process::{bmp_monitor_key, Service};

use netnexus_contracts::process::{KINDS, WORKER_FLAG};
use std::{
    env,
    sync::atomic::{AtomicBool, Ordering},
};

static PROCESS_HOST: AtomicBool = AtomicBool::new(false);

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
        std::process::exit(2);
    };
    netnexus_sub_process::run(kind)
}

#[cfg(test)]
use {serde_json::Value, tokio::net::TcpListener};

#[cfg(test)]
mod tests;
