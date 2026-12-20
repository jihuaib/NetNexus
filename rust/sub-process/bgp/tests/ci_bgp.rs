//! BGP public API and in-process wire peer tests. Only loopback is used.
use anyhow::Result;
use netnexus_bgp::{database_files, Bgp};
use netnexus_bgp_codec::{
    self as wire, decode_message, encode_message, AddressFamily, BgpUpdate, Context, Message, Open,
};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc, time::Duration};
use tempfile::tempdir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(10);
const LOOPBACK: &str = "127.0.0.1";
fn service(path: &Path) -> Result<Bgp> {
    Bgp::new(path, Arc::new(|_, _| {}))
}
fn config(port: u16, ids: &[u8]) -> Value {
    json!({"listenIp":LOOPBACK,"routerId":"192.0.2.1","localAs":65001,"addressFamily":ids,"port":port})
}
async fn start(bgp: &Bgp, ids: &[u8], options: Value) -> Result<u16> {
    let listener = TcpListener::bind((LOOPBACK, 0)).await?;
    let port = listener.local_addr()?.port();
    let mut cfg = config(port, ids);
    cfg.as_object_mut()
        .unwrap()
        .extend(options.as_object().unwrap().clone());
    drop(listener);
    bgp.call("startBgp", vec![cfg]).await?;
    Ok(port)
}

#[tokio::test]
async fn bgp_listen_error() -> Result<()> {
    let dir = tempdir()?;
    let bgp = service(dir.path())?;
    let blocker = TcpListener::bind((LOOPBACK, 0)).await?;
    let cfg = config(blocker.local_addr()?.port(), &[1]);
    let error = bgp.call("startBgp", vec![cfg.clone()]).await.unwrap_err();
    assert_eq!(
        error.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::AddrInUse
    );
    assert!(!bgp.running().await);
    drop(blocker);
    bgp.call("startBgp", vec![cfg.clone()]).await?;
    assert!(bgp.running().await);
    assert!(bgp.call("startBgp", vec![cfg]).await.is_err());
    bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bgp_database_delete_app() -> Result<()> {
    let dir = tempdir()?;
    let bgp = service(dir.path())?;
    assert_eq!(
        bgp.call("getRouteDatabaseInfo", vec![]).await?["exists"],
        false
    );
    start(&bgp, &[1], json!({})).await?;
    let running = bgp.call("getRouteDatabaseInfo", vec![]).await?;
    assert_eq!(running["canDelete"], false);
    assert_eq!(running["busy"], true);
    assert!(bgp.call("deleteRouteDatabase", vec![]).await.is_err());
    assert!(database_files(dir.path(), true).is_err());
    bgp.shutdown().await;
    let file = running["dbPath"].as_str().unwrap();
    let artifact = |suffix: &str| dir.path().join(format!("{file}{suffix}"));
    for suffix in ["", "-wal", "-shm", "-journal", ".backup", "-wal.backup"] {
        std::fs::write(artifact(suffix), b"keep")?;
    }
    let info = bgp.call("getRouteDatabaseInfo", vec![]).await?;
    assert_eq!(info["canDelete"], true);
    assert_eq!(info["totalSize"], 16);
    assert_eq!(info["fileCount"], 4);
    let deleted = bgp.call("deleteRouteDatabase", vec![]).await?;
    assert_eq!(deleted["deletedFileCount"], 4);
    assert_eq!(deleted["reclaimedBytes"], 16);
    assert_eq!(deleted["exists"], false);
    assert_eq!(deleted["busy"], false);
    assert_eq!(
        bgp.call("deleteRouteDatabase", vec![]).await?["deleted"],
        false
    );
    for suffix in [".backup", "-wal.backup"] {
        assert_eq!(std::fs::read(artifact(suffix))?, b"keep");
    }
    std::fs::write(artifact(""), b"preserve")?;
    std::fs::create_dir(artifact("-shm"))?;
    assert!(bgp.call("deleteRouteDatabase", vec![]).await.is_err());
    assert_eq!(std::fs::read(artifact(""))?, b"preserve");
    Ok(())
}

#[tokio::test]
async fn bgp_process_route_ownership() -> Result<()> {
    let dir = tempdir()?;
    let input = json!({"prefix":"203.0.113.77","mask":32,"count":1,"rd":"0:0","pathId":0});
    for fresh in [true, false] {
        let bgp = service(dir.path())?;
        assert!(bgp
            .call("generateIpv4Routes", vec![input.clone()])
            .await
            .is_err());
        start(&bgp, &[1], json!({})).await?;
        assert!(service(dir.path()).is_err());
        if fresh {
            assert_eq!(
                bgp.call("generateIpv4Routes", vec![input.clone()]).await?["total"],
                1
            );
        }
        let page = bgp
            .call("getRoutes", vec![json!(1), json!(1), json!(25)])
            .await?;
        assert_eq!(page["total"], 1);
        assert_eq!(page["list"][0]["ip"], "203.0.113.77");
        let detail = bgp
            .call("getRouteDetail", vec![json!(1), page["list"][0].clone()])
            .await?;
        assert_eq!(detail["ip"], "203.0.113.77");
        assert!(bgp
            .call("generateIpv4LabelRoutes", vec![input.clone()])
            .await
            .is_err());
        bgp.shutdown().await;
    }
    Ok(())
}

#[path = "ci_bgp/session.rs"]
mod session;
