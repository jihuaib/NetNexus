//! Application lifecycle and per-instance state owned by the service host.
mod bmp_reader;
mod events;
mod grpc;
mod listeners;
mod rpki;
mod services;
mod settings;
mod syslog;
mod tools;
mod transfers;
mod yang;

use netnexus_bmp_sample::{Page, Sample};
use netnexus_storage::Store;
use netnexus_syslog::Syslog;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

pub use bmp_reader::{BmpReader, BmpSource};
pub use events::{Event, Subscription};
pub use listeners::{Listener, ProtocolHost};
pub use netnexus_bmp_sample::PAGE_SIZES;
pub use netnexus_contracts::{Error, FtpUser};
pub use netnexus_network_tools as network;
pub use netnexus_routing::{BmpQuery, Protocol, Routing, RoutingRevisions};
pub use netnexus_rpki::{Operation as RpkiOperation, RECORD_REQUEST_BYTES as RPKI_RECORD_BYTES};
pub use netnexus_services::{
    snmp_event, Lease, Operation as ServiceOperation, Protocol as NetworkProtocol, SnmpAction,
};
pub use netnexus_syslog::Config as SyslogConfig;
pub use services::Services;
pub use settings::{Configuration, Settings, UpdatePreferences};
pub use syslog::SavedConfig;
pub use tools::{HistoryKind, ToolConfig, Tools};
pub use transfers::{FtpUserChange, Transfer, TransferAccess, Transfers};

pub struct Runtime {
    pub grpc: grpc::Grpc,
    pub yang: yang::Yang,
    pub settings: Configuration,
    pub routing: Arc<Routing>,
    host: Option<Arc<dyn ProtocolHost>>,
    pub tools: Tools,
    pub sockets: netnexus_socket_tools::SocketTools,
    pub transfers: Transfers,
    pub services: Services,
    rpki: rpki::Rpki,
    syslog: Syslog,
    sample: Mutex<Sample>,
    events: Arc<events::Events>,
    stopping: watch::Sender<bool>,
}

impl Runtime {
    pub fn new(store: Arc<Store>, syslog_loopback: bool) -> anyhow::Result<Self> {
        Self::with_transfers(store, syslog_loopback, TransferAccess::Desktop, false)
    }

    pub fn with_transfers(
        store: Arc<Store>,
        syslog_loopback: bool,
        access: TransferAccess,
        transfer_loopback: bool,
    ) -> anyhow::Result<Self> {
        Self::with_host(store, syslog_loopback, access, transfer_loopback, None)
    }

    pub fn with_host(
        store: Arc<Store>,
        syslog_loopback: bool,
        access: TransferAccess,
        transfer_loopback: bool,
        host: Option<Arc<dyn ProtocolHost>>,
    ) -> anyhow::Result<Self> {
        Self::with_listeners(
            store,
            syslog_loopback,
            access,
            transfer_loopback,
            false,
            host,
        )
    }

    pub fn with_listeners(
        store: Arc<Store>,
        syslog_loopback: bool,
        access: TransferAccess,
        transfer_loopback: bool,
        services_loopback: bool,
        host: Option<Arc<dyn ProtocolHost>>,
    ) -> anyhow::Result<Self> {
        let settings = Configuration::load(store.clone())?;
        let sample = Mutex::new(Sample::load()?);
        let syslog = if syslog_loopback {
            Syslog::loopback()
        } else {
            Syslog::new()
        };
        let (stopping, stop) = watch::channel(false);
        let events = events::Events::start(syslog.subscribe(), stop);
        let routing = if host.is_some() {
            Routing::settings(store.directory(), stopping.subscribe())?
        } else {
            let bus = events.clone();
            let emit = Arc::new(move |name: &str, data| bus.routing(name, data));
            Routing::new(store.directory(), emit, stopping.subscribe())?
        };
        Ok(Self {
            grpc: grpc::Grpc::new(store.directory(), host.clone(), events.clone()),
            yang: yang::Yang::new(store.directory(), host.clone(), events.clone()),
            routing: Arc::new(routing),
            host: host.clone(),
            rpki: rpki::Rpki::new(
                store.clone(),
                services_loopback,
                host.is_none(),
                &events,
                stopping.subscribe(),
            ),
            services: Services::new(
                store.clone(),
                services_loopback,
                host.clone(),
                &events,
                stopping.subscribe(),
            ),
            transfers: Transfers::new(
                store.directory(),
                access,
                transfer_loopback,
                host,
                &events,
                stopping.subscribe(),
            )?,
            tools: Tools::new(store.clone(), stopping.subscribe()),
            sockets: netnexus_socket_tools::SocketTools::new(),
            settings,
            syslog,
            sample,
            events,
            stopping,
        })
    }

    pub fn worker_pids(&self) -> Vec<(u32, String)> {
        self.host.as_ref().map_or_else(Vec::new, |host| host.pids())
    }

    pub fn publish_routing(&self, name: &str, data: serde_json::Value) {
        if name == "bmp:runtimeChanged" {
            self.routing.observe_bmp_runtime(&data);
        }
        self.events.routing(name, data);
    }

    pub fn publish_listener(&self, listener: Listener, data: serde_json::Value) {
        match listener {
            Listener::Rpki => self.rpki.publish(&self.events, data),
            Listener::Service(protocol) => self.services.publish(&self.events, protocol, data),
            Listener::Syslog => self.events.syslog(data),
            Listener::Ftp | Listener::Tftp => self.transfers.publish(&self.events, listener, data),
        }
    }

    pub fn resync(&self) {
        self.events.resync();
    }

    pub fn subscribe(&self) -> Subscription {
        self.events.subscribe()
    }

    pub fn stopping(&self) -> watch::Receiver<bool> {
        self.stopping.subscribe()
    }

    pub fn request_stop(&self) {
        self.stopping.send_replace(true);
    }

    pub async fn shutdown(&self) {
        self.request_stop();
        // Serialize with any in-flight start. A later start will observe the stop flag.
        let _guard = self.settings.lock().await;
        self.services.shutdown().await;
        self.rpki.shutdown().await;
        tokio::join!(
            async {
                if let Some(host) = &self.host {
                    host.shutdown().await;
                } else {
                    let _ = self.syslog.stop().await;
                }
            },
            self.sockets.shutdown(),
            self.transfers.shutdown(),
            self.routing.shutdown()
        );
    }

    pub async fn sample_page(self: &Arc<Self>, page: u32, size: u32) -> anyhow::Result<Page> {
        let runtime = self.clone();
        tokio::task::spawn_blocking(move || runtime.sample.lock().unwrap().page(page, size)).await?
    }
}
