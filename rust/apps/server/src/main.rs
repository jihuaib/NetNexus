use anyhow::{bail, Context, Result};
use netnexus_api::Service;
use std::{net::SocketAddr, path::PathBuf};

const DEFAULT_LISTEN: &str = "127.0.0.1:18443";
const DEFAULT_DATA_DIR: &str = "netnexus-data";

fn main() -> Result<()> {
    netnexus_api::init_process_host();
    run()
}

#[tokio::main]
async fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut directory = PathBuf::from(DEFAULT_DATA_DIR);
    let mut address: SocketAddr = DEFAULT_LISTEN.parse()?;
    let mut loopback = false;
    let mut transfer_root = None;
    let mut transfer_loopback = false;
    let mut services_loopback = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--listen") => {
                address = args
                    .next()
                    .context("缺少监听地址")?
                    .to_string_lossy()
                    .parse()?
            }
            Some("--data-dir") => directory = PathBuf::from(args.next().context("缺少数据目录")?),
            Some("--syslog-loopback") => loopback = true,
            Some("--transfer-loopback") => transfer_loopback = true,
            Some("--services-loopback") => services_loopback = true,
            Some("--transfer-root") => {
                transfer_root = Some(PathBuf::from(args.next().context("缺少共享目录")?))
            }
            Some("--version" | "-V") => {
                println!("netnexus-server {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Some("--help" | "-h") => {
                println!("netnexus-server [--version] [--listen {DEFAULT_LISTEN}] [--data-dir ./{DEFAULT_DATA_DIR}] [--syslog-loopback] [--transfer-root DIR] [--transfer-loopback] [--services-loopback]");
                return Ok(());
            }
            _ => bail!("不支持的参数 {:?}，请使用 --help 查看帮助", arg),
        }
    }
    let service = Service::server_with_listeners(
        directory.clone(),
        address,
        loopback,
        transfer_root,
        transfer_loopback,
        services_loopback,
    )
    .await?;
    println!("Listening on {}", service.origin());
    println!(
        "服务访问码文件 {}",
        directory.join("access-token").display()
    );
    let result = wait_for_stop().await;
    service.shutdown().await;
    result
}

async fn wait_for_stop() -> Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = terminate.recv() => (),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}
