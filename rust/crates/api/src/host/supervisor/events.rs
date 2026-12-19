//! Relay a bounded subscription per child into the owning instance's event channels.
use super::{client::send, sockets, Instance};
use crate::shared::{process::EVENTS, Kind};
use anyhow::{ensure, Result};
use axum::{body::Body, extract::Request};
use futures_util::TryStreamExt;
use hyper::client::conn::http2::SendRequest;
use netnexus_core::{Listener, Runtime};
use serde_json::Value;
use std::sync::{Arc, Weak};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt},
    sync::oneshot,
};
use tokio_util::io::StreamReader;

const EVENT_LIMIT: u64 = 2 * 1024 * 1024;

pub(super) fn resync(kind: Kind, runtime: &Runtime) {
    if matches!(kind, Kind::Tcp | Kind::Udp) {
        runtime.sockets.resync();
    } else {
        runtime.resync();
    }
}

fn dispatch(kind: Kind, runtime: &Runtime, mut event: Value) {
    if event["type"] == "resync" {
        return resync(kind, runtime);
    }
    match kind {
        Kind::Ftp => runtime.publish_listener(Listener::Ftp, event),
        Kind::Tftp => runtime.publish_listener(Listener::Tftp, event),
        Kind::Syslog => runtime.publish_listener(Listener::Syslog, event),
        Kind::Tcp | Kind::Udp => sockets::relay(&runtime.sockets, event),
        Kind::Bgp | Kind::Bmp => {
            let data = event["data"].take();
            if let Some(name) = event["type"].as_str() {
                runtime.publish_routing(name, data);
            }
        }
    }
}

pub(super) async fn relay(
    instance: Arc<Instance>,
    kind: Kind,
    client: SendRequest<Body>,
    ready: oneshot::Sender<()>,
    stopped: Arc<tokio::sync::Notify>,
) -> Result<()> {
    let request = Request::builder().uri(EVENTS).body(Body::empty())?;
    let response = send(client, request).await?;
    ensure!(response.status().is_success(), "订阅协议事件失败");
    let stream = response
        .into_body()
        .into_data_stream()
        .map_err(std::io::Error::other);
    let mut reader = StreamReader::new(stream);
    let _ = ready.send(());
    let mut line = Vec::new();
    loop {
        line.clear();
        let size = (&mut reader)
            .take(EVENT_LIMIT)
            .read_until(b'\n', &mut line)
            .await?;
        ensure!(size != 0 && line.last() == Some(&b'\n'), "子进程事件流中断");
        let Some(runtime) = instance.runtime.get().and_then(Weak::upgrade) else {
            return Ok(());
        };
        let event: Value = serde_json::from_slice(&line)?;
        let last = match kind {
            Kind::Bgp | Kind::Bmp => {
                matches!(
                    event["type"].as_str(),
                    Some("bgp:runtimeChanged" | "bmp:runtimeChanged")
                ) && event["data"]["running"] == false
            }
            _ => event["type"] == 2 && event["data"]["status"] == "stopped",
        };
        dispatch(kind, &runtime, event);
        if last {
            stopped.notify_one();
        }
    }
}
