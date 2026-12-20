//! Relay a bounded subscription per child into the owning instance's event channels.
use super::Instance;
use netnexus_contracts::Kind;
use netnexus_core::{Listener, NetworkProtocol, Runtime};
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
        Kind::Dhcp | Kind::Ntp | Kind::Radius | Kind::Hwtacacs | Kind::Snmp => {
            let protocol = NetworkProtocol::from_kind(kind).expect("service kind");
            runtime.publish_listener(Listener::Service(protocol), event);
        }
        Kind::Grpc => runtime.grpc.relay(event["data"].take()),
        Kind::Yang => {
            let data = event["data"].take();
            if let Some(name) = event["type"].as_str() {
                runtime.yang.relay(name, data);
            }
        }
        Kind::Rpki => runtime.publish_listener(Listener::Rpki, event),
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
        let event = if kind == Kind::Yang {
            events.receive_large_xml().await?
        } else {
            events.receive().await?
        };
        let Some(runtime) = instance.runtime.get().and_then(Weak::upgrade) else {
            return Ok(());
        };
        let listener_stopped =
            |event_type: u8| event["type"] == event_type && event["data"]["status"] == "stopped";
        let last = match kind {
            Kind::Bgp | Kind::Bmp => {
                matches!(
                    event["type"].as_str(),
                    Some("bgp:runtimeChanged" | "bmp:runtimeChanged")
                ) && event["data"]["running"] == false
            }
            Kind::Dhcp | Kind::Ntp | Kind::Radius | Kind::Hwtacacs | Kind::Snmp => {
                listener_stopped(
                    NetworkProtocol::from_kind(kind)
                        .expect("service kind")
                        .status_event(),
                )
            }
            Kind::Rpki => event["type"] == "runtime" && event["data"]["running"] == false,
            Kind::Ftp => listener_stopped(netnexus_ftp::event::SERVER_STATUS),
            Kind::Tftp => listener_stopped(netnexus_tftp::event::SERVER_STATUS),
            Kind::Syslog => listener_stopped(netnexus_syslog::event::SERVER_STATUS),
            Kind::Yang => {
                matches!(event["type"].as_str(), Some("netconf:sessionEvent"))
                    && matches!(
                        event["data"]["status"].as_str(),
                        Some("disconnected" | "error")
                    )
            }
            Kind::Tcp | Kind::Udp | Kind::Grpc => false,
        };
        let failed = last && event["data"]["unexpected"] == true;
        dispatch(kind, &runtime, event);
        if last && kind == Kind::Yang {
            let state = runtime.clone();
            tokio::spawn(async move {
                state.yang.reap().await;
            });
        }
        if failed && kind == Kind::Bmp {
            // A global TCP-AO failure has already stopped the listener and
            // drained its writers. Relinquish the child and invalidate leases.
            return Ok(());
        }
        if failed && kind == Kind::Rpki {
            tokio::spawn(async move {
                runtime.reap_rpki().await;
            });
        }
        if last {
            stopped.notify_one();
        }
    }
}
