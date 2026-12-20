//! Shared command-line conventions for the interactive mocks and transfer clients.
use anyhow::{Context, Result};
use std::{future::Future, net::SocketAddr, time::Duration};
use tokio::{net::lookup_host, runtime::Builder};

pub fn option<'a>(args: &'a [String], flag: &str, default: &'a str) -> &'a str {
    args.windows(2)
        .find(|pair| pair[0] == flag && !pair[1].starts_with("--") && !pair[1].is_empty())
        .map(|pair| pair[1].as_str())
        .or_else(|| {
            let prefix = format!("{flag}=");
            args.iter().find_map(|arg| arg.strip_prefix(&prefix))
        })
        .unwrap_or(default)
}

// FTP and TFTP historically allow text such as "--test" as a separate
// password or payload argument, unlike the interactive server flags.
pub fn transfer_value<'a>(args: &'a [String], flag: &str, default: &'a str) -> &'a str {
    args.windows(2)
        .find(|pair| pair[0] == flag && !pair[1].is_empty())
        .map(|pair| pair[1].as_str())
        .unwrap_or_else(|| option(args, flag, default))
}

pub fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|arg| arg == name)
}

pub fn port(args: &[String], default: &str) -> Result<u16> {
    let raw = option(args, "--port", default);
    raw.parse()
        .with_context(|| format!("--port 端口非法: {raw}"))
}

pub fn timeout(args: &[String], default: &str) -> Result<Duration> {
    let raw = option(args, "--timeout", default);
    let ms = raw
        .parse::<std::num::NonZeroU64>()
        .with_context(|| format!("--timeout 参数非法: {raw}"))?;
    Ok(Duration::from_millis(ms.get()))
}

pub fn run<T>(future: impl Future<Output = Result<T>>) -> Result<T> {
    Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(future)
}

pub async fn resolve(host: &str, port: u16, ipv6: bool) -> Result<SocketAddr> {
    lookup_host((host, port))
        .await?
        .find(|addr| addr.is_ipv6() == ipv6)
        .with_context(|| format!("地址族与服务器地址不匹配: {host}"))
}

// Transfer scripts emit their errors as NDJSON; an empty error tells the driver
// to return a failing status without appending a duplicate diagnostic.
pub fn closed(completed: bool) -> Result<()> {
    println!(
        "{}",
        serde_json::json!({"event": "closed", "completed": completed})
    );
    anyhow::ensure!(completed, "");
    Ok(())
}
