//! Host-side protocol operations. Reading a snapshot never creates a worker.
pub(super) mod bmp_reader;
mod listeners;
mod routing;
pub(super) mod sockets;

use super::process::{Registry, Worker};
use axum::{extract::Request, http::Method, response::Response};
use netnexus_contracts::{process::ROUTING_RUNTIME, Kind};
use netnexus_core::Runtime;
use netnexus_log::Logger;
use serde_json::Value;
use std::{path::Path, sync::Arc};

const TRANSITION_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

pub(super) struct Workers {
    registry: Registry,
    bgp: routing::Owner,
    bmp: routing::Owner,
}

impl Worker {
    pub(super) async fn request(&self, req: Request) -> anyhow::Result<Response> {
        self.client().await?.send(req).await
    }

    async fn json(&self, method: Method, path: &str, input: Value) -> anyhow::Result<Value> {
        self.client().await?.json(method, path, input).await
    }
}

impl Workers {
    pub(super) fn new(
        directory: &Path,
        syslog_loopback: bool,
        transfer_loopback: bool,
        services_loopback: bool,
        logger: Logger,
    ) -> Arc<Self> {
        Arc::new(Self {
            registry: Registry::for_instance(
                directory,
                syslog_loopback,
                transfer_loopback,
                services_loopback,
                logger,
            ),
            bgp: routing::Owner::default(),
            bmp: routing::Owner::default(),
        })
    }

    pub(super) fn attach(&self, state: &Arc<Runtime>) {
        self.registry.attach(state);
    }

    pub(super) async fn sync_logging(&self) -> anyhow::Result<()> {
        self.registry.sync_logging().await
    }

    pub(super) fn get(&self, kind: Kind) -> &Worker {
        self.registry.get(kind)
    }

    pub(super) async fn running(&self) -> bool {
        // Socket tools may stay idle after a connection closes.
        if [
            Kind::Ftp,
            Kind::Tftp,
            Kind::Syslog,
            Kind::Rpki,
            Kind::Yang,
            Kind::Grpc,
        ]
        .into_iter()
        .chain(netnexus_core::NetworkProtocol::ALL.map(netnexus_core::NetworkProtocol::kind))
        .any(|kind| self.get(kind).pid().is_some())
        {
            return true;
        }
        for kind in [Kind::Bgp, Kind::Bmp] {
            let worker = self.get(kind);
            if worker.pid().is_some()
                && worker
                    .json(axum::http::Method::GET, ROUTING_RUNTIME, Value::Null)
                    .await
                    .is_ok_and(|v| v["running"] == true)
            {
                return true;
            }
        }
        sockets::running(self).await
    }
}
