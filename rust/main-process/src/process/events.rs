//! Relay a bounded subscription per child into the owning instance's event channels.
use super::Instance;
use netnexus_contracts::Kind;
use netnexus_core::{Listener, Runtime};
use netnexus_transport::client::Client;
use serde_json::Value;
use std::sync::{Arc, Weak};
use tokio::sync::oneshot;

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
        Kind::Tcp | Kind::Udp => {
            if let Some(owner) = event["owner"].as_str().and_then(|s| s.parse().ok()) {
                runtime.sockets.relay(owner, event["frame"].take());
            }
        }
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
    client: Client,
    ready: oneshot::Sender<()>,
    stopped: Arc<tokio::sync::Notify>,
) -> anyhow::Result<()> {
    let mut events = client.subscribe().await?;
    let _ = ready.send(());
    loop {
        let event = events.receive().await?;
        let Some(runtime) = instance.runtime.get().and_then(Weak::upgrade) else {
            return Ok(());
        };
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
