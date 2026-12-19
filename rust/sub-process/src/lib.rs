//! Protocol child entry. Each run constructs exactly one runtime and owns its shutdown.
mod ftp;
mod routing;
mod sockets;
mod syslog;
mod tftp;

use anyhow::Result;
use netnexus_contracts::{
    process::{GENERATION, LOOPBACK},
    Kind,
};
use netnexus_protocol_http::error::{bad, Error};
use netnexus_routing::Protocol;
use netnexus_transfer_fs::Root;
use std::env;

/// Run the selected protocol until its parent closes the pipe, then exit the process.
pub fn run(kind: Kind) -> ! {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("无法创建协议运行时");
    let result = runtime.block_on(start(kind));
    // tokio's stdio adapter may still have a blocking read after a pipe
    // error. Shutdown of the selected protocol has already completed.
    if let Err(error) = result {
        eprintln!("{} 子进程退出: {error}", kind.label());
        std::process::exit(1);
    }
    std::process::exit(0);
}

async fn start(kind: Kind) -> Result<()> {
    let generation: u64 = env::var(GENERATION)?.parse()?;
    let loopback = env::var(LOOPBACK)? == "1";
    match kind {
        Kind::Ftp => ftp::serve(loopback).await,
        Kind::Tftp => tftp::serve(loopback).await,
        Kind::Syslog => syslog::serve(loopback).await,
        Kind::Bgp => routing::serve(Protocol::Bgp, generation).await?,
        Kind::Bmp => routing::serve(Protocol::Bmp, generation).await?,
        Kind::Tcp | Kind::Udp => sockets::serve(kind, generation).await,
    }
    Ok(())
}

// Reopen the authorized path component-by-component in the file-serving child.
async fn open_transfer_root(path: &str) -> Result<Root, Error> {
    Root::open_canonical(path.into())
        .await
        .map_err(|_| bad("根目录不存在、含符号链接或无法访问".into()))
}
