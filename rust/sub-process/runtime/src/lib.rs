//! Protocol child entry. Each run constructs exactly one runtime and owns its shutdown.
mod ftp;
mod grpc;
mod routing;
mod rpki;
mod services;
mod sockets;
mod syslog;
mod tftp;
mod yang;

use anyhow::Result;
use axum::{routing::put, Json, Router};
use netnexus_contracts::{
    process::{GENERATION, LOGGING, LOG_DIR, LOG_SETTINGS, LOOPBACK},
    Kind,
};
use netnexus_log::{process_logger, LogSettings, Logger};
use netnexus_protocol_http::error::{bad, Error};
use netnexus_routing::Protocol;
use netnexus_transfer_fs::Root;
use serde_json::Value;
use std::env;
use tokio::sync::broadcast;

const WORKER_IO_THREADS: usize = 2;

/// Run the selected protocol until its parent closes the pipe, then exit the process.
pub fn run(kind: Kind) -> ! {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(WORKER_IO_THREADS)
        .enable_all()
        .build()
        .expect("无法创建协议运行时");
    let result = runtime.block_on(start(kind));
    // tokio's stdio adapter may still have a blocking read after a pipe
    // error. Shutdown of the selected protocol has already completed.
    if let Err(error) = &result {
        eprintln!("{} 子进程退出: {error}", kind.label());
    }
    // process::exit skips destructors, including the log writer's guard.
    if let Some(logger) = process_logger() {
        logger.flush();
    }
    std::process::exit(i32::from(result.is_err()));
}

async fn start(kind: Kind) -> Result<()> {
    let generation: u64 = env::var(GENERATION)?.parse()?;
    let loopback = env::var(LOOPBACK)? == "1";
    // Diagnostics are optional. An invalid launch snapshot must never block a protocol.
    if let Some(directory) = env::var_os(LOG_DIR) {
        let settings = env::var(LOG_SETTINGS)
            .ok()
            .and_then(|value| serde_json::from_str(&value).ok())
            .unwrap_or_default();
        Logger::protocol(directory.into(), kind.name(), settings).install();
    }
    tracing::info!(protocol = kind.name(), generation, "正在初始化协议子进程");
    match kind {
        Kind::Dhcp | Kind::Ntp | Kind::Radius | Kind::Hwtacacs | Kind::Snmp => {
            let protocol = netnexus_services::Protocol::from_kind(kind).expect("service kind");
            services::serve(protocol, loopback).await?;
        }
        Kind::Yang => yang::serve().await?,
        Kind::Grpc => grpc::serve(loopback).await?,
        Kind::Rpki => rpki::serve(loopback).await?,
        Kind::Ftp => ftp::serve(loopback).await,
        Kind::Tftp => tftp::serve(loopback).await,
        Kind::Syslog => syslog::serve(loopback).await,
        Kind::Bgp => routing::serve(Protocol::Bgp, generation).await?,
        Kind::Bmp => routing::serve(Protocol::Bmp, generation).await?,
        Kind::Tcp | Kind::Udp => sockets::serve(kind, generation).await,
    }
    tracing::info!(protocol = kind.name(), generation, "协议子进程已停止");
    Ok(())
}

// Register this on the inherited pipe only, outside all protocol routers.
async fn serve(router: Router, events: broadcast::Receiver<Value>) {
    let router = router.route(LOGGING, put(update_logging));
    netnexus_transport::server::serve(router, events).await;
}

async fn update_logging(Json(settings): Json<LogSettings>) -> Result<Json<()>, Error> {
    let logger = process_logger().ok_or_else(|| bad("协议日志未初始化".into()))?;
    logger.update(settings);
    tracing::info!("协议日志配置已更新");
    Ok(Json(()))
}

// Reopen the authorized path component-by-component in the file-serving child.
async fn open_transfer_root(path: &str) -> Result<Root, Error> {
    Root::open_canonical(path.into())
        .await
        .map_err(|_| bad("根目录不存在、含符号链接或无法访问".into()))
}
