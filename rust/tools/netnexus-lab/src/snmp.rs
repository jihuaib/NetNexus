//! Local NETNEXUS-DEMO-MIB agent. As in the original demo, authorization is
//! disabled and the configured community is only a hint for a browser session.
mod mib;
mod trap;
mod wire;

use crate::transfer_utils;
use anyhow::{ensure, Result};
use serde_json::json;
use std::{env, path::Path};
use tokio::net::UdpSocket;

const DEFAULT_PORT: u16 = 10_161;
const MIB_PATH: &str = "scripts/manual/snmp/mibs/NETNEXUS-DEMO-MIB.mib";

pub fn send_traps(args: &[String]) -> Result<()> {
    trap::run(args)
}

fn port<'a>(args: impl Iterator<Item = &'a String>, default: u16) -> Result<u16> {
    for arg in args {
        let Ok(port) = arg.trim().parse::<f64>() else {
            continue;
        };
        if port == 0.0 || port.is_nan() {
            continue;
        }
        ensure!(
            port.fract() == 0.0 && (1.0..=f64::from(u16::MAX)).contains(&port),
            "Invalid SNMP port: {arg}"
        );
        return Ok(port as u16);
    }
    Ok(default)
}

pub fn run(args: &[String]) -> Result<()> {
    let port = port(
        args.first()
            .into_iter()
            .chain(env::var("SNMP_DEMO_PORT").ok().as_ref()),
        DEFAULT_PORT,
    )?;
    let host = env::var("SNMP_DEMO_HOST")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "127.0.0.1".into());
    let community = args
        .get(1)
        .filter(|s| !s.is_empty())
        .cloned()
        .or_else(|| {
            env::var("SNMP_DEMO_COMMUNITY")
                .ok()
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "public".into());
    let verbose = env::var("SNMP_DEMO_VERBOSE").as_deref() == Ok("1");
    transfer_utils::run(serve(&host, port, &community, verbose))
}

async fn shutdown() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

async fn serve(host: &str, port: u16, community: &str, verbose: bool) -> Result<()> {
    let addr = transfer_utils::resolve(host, port, host.contains(':')).await?;
    let socket = UdpSocket::bind(addr).await?;
    let mut mib = mib::Mib::new();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join(MIB_PATH);
    let path = source.canonicalize().unwrap_or_else(|_| MIB_PATH.into());
    println!("[snmp-demo-agent] listening");
    println!("  host: {host}");
    println!("  port: {port}");
    println!("  community: {community}");
    println!("  MIB: {}", path.display());
    println!("\nUseful OIDs:");
    println!("  demoAgentName.0     {}", wire::dotted(mib::NAME));
    println!("  demoWritableName.0  {}", wire::dotted(mib::WRITABLE_NAME));
    println!(
        "  demoIfName column   {}.{}",
        wire::dotted(mib::ENTRY),
        mib::IF_NAME
    );
    println!(
        "  demoIfAlias column  {}.{}",
        wire::dotted(mib::ENTRY),
        mib::ALIAS
    );
    println!("\nPress Ctrl+C to stop.");

    let mut buffer = vec![0; wire::MAX_DATAGRAM];
    let stop = shutdown();
    tokio::pin!(stop);
    loop {
        let (size, peer) = tokio::select! {
            result = &mut stop => { result?; break; }
            result = socket.recv_from(&mut buffer) => result?,
        };
        let request = match wire::Request::decode(&buffer[..size]) {
            Ok(request) => request,
            Err(error) => {
                eprintln!("[snmp-demo-agent] request error: {error}");
                continue;
            }
        };
        let (response, pdu) = mib.handle(&request, verbose);
        if let Err(error) = socket.send_to(&response, peer).await {
            eprintln!("[snmp-demo-agent] request error: {error}");
            continue;
        }
        if verbose {
            let data = json!({"pdu":pdu,"rinfo":{
                "address":peer.ip().to_string(),
                "family":if peer.is_ipv4() {"IPv4"} else {"IPv6"},
                "port":peer.port(),
                "size":size,
            }});
            println!("[snmp-demo-agent] request: {data}");
        }
    }
    println!("\n[snmp-demo-agent] stopped");
    Ok(())
}
