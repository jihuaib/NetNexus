//! Merge the two socket worker snapshots and maintain active operator leases.
use super::Workers;
use crate::shared::{
    sockets::{owner_path, RUNNING, SNAPSHOT},
    Kind,
};
use axum::http::Method;
use netnexus_socket_tools::{SocketTools, GENERATION_SPAN};
use serde_json::{json, Value};
use std::time::Duration;

pub(in crate::host) async fn request(
    workers: &Workers,
    kind: Kind,
    path: &str,
    owner: u128,
    input: Value,
) -> anyhow::Result<Value> {
    workers
        .get(kind)
        .json(Method::POST, &owner_path(path, owner), input)
        .await
}

pub(super) fn relay(sockets: &SocketTools, mut event: Value) {
    if let Some(owner) = event["owner"].as_str().and_then(|s| s.parse().ok()) {
        sockets.relay(owner, event["frame"].take());
    }
}

pub(super) async fn running(workers: &Workers) -> bool {
    for kind in [Kind::Tcp, Kind::Udp] {
        let worker = workers.get(kind);
        if worker.pid().is_some()
            && worker
                .json(Method::GET, RUNNING, Value::Null)
                .await
                .is_ok_and(|v| v == true)
        {
            return true;
        }
    }
    false
}

async fn state(workers: &Workers, kind: Kind, owner: u128) -> anyhow::Result<Value> {
    let worker = workers.get(kind);
    let generation = worker.generation();
    if worker.pid().is_some() {
        let path = format!("{SNAPSHOT}/{owner}");
        match worker.json(Method::GET, &path, Value::Null).await {
            Err(_) if worker.pid().is_none() => (),
            result => return result,
        }
    }
    Ok(json!({"seq": generation * GENERATION_SPAN}))
}

pub(in crate::host) async fn snapshot(workers: &Workers, owner: u128) -> anyhow::Result<Value> {
    let (tcp, udp) = tokio::try_join!(
        state(workers, Kind::Tcp, owner),
        state(workers, Kind::Udp, owner)
    )?;
    // Preserve the original aggregate cursor for readers of the old shape.
    // A null state now has its own cursor, independent of the other worker.
    Ok(json!({
        "seq": tcp["seq"].as_u64().unwrap_or(0).max(udp["seq"].as_u64().unwrap_or(0)),
        "tcpSeq":tcp["seq"], "udpSeq":udp["seq"],
        "tcp":tcp["tcp"], "udp":udp["udp"]
    }))
}

/// The operator has a WS subscription in the host only. Polling an existing
/// session renews its lease in each child without creating workers or sockets.
pub(in crate::host) async fn keep_alive(workers: &Workers, owner: u128) {
    loop {
        tokio::time::sleep(Duration::from_secs(20)).await;
        let _ = tokio::join!(
            state(workers, Kind::Tcp, owner),
            state(workers, Kind::Udp, owner)
        );
    }
}
