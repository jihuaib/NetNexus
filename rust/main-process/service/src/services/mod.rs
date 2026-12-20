//! Protocol service configuration and transitions. No listener starts on read.
mod config;
use self::config::Document;
use crate::{events::Events, Error, Listener, ProtocolHost, Runtime};
use netnexus_services::{Operation, Protocol, Server, SnmpAction};
use netnexus_storage::Store;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};
use tokio::sync::{watch, Mutex};

struct Entry {
    // Serialize this protocol's writes and transitions independently. Cache
    // only its public projection, so a reconnect never needs live credentials.
    saved: Mutex<Option<Value>>,
    local: Option<Server>,
    cursor: Arc<AtomicU64>,
}

pub struct Services {
    store: Arc<Store>,
    host: Option<Arc<dyn ProtocolHost>>,
    entries: BTreeMap<Protocol, Entry>,
}

impl Services {
    pub(super) fn new(
        store: Arc<Store>,
        loopback: bool,
        host: Option<Arc<dyn ProtocolHost>>,
        events: &Events,
        stop: watch::Receiver<bool>,
    ) -> Self {
        let entries = Protocol::ALL
            .into_iter()
            .map(|protocol| {
                let cursor = Arc::new(AtomicU64::new(0));
                let local = host.is_none().then(|| {
                    let server = Server::new(protocol, loopback, store.directory());
                    events.service(
                        protocol.event(),
                        server.subscribe(),
                        stop.clone(),
                        cursor.clone(),
                    );
                    server
                });
                (
                    protocol,
                    Entry {
                        local,
                        cursor,
                        saved: Mutex::default(),
                    },
                )
            })
            .collect();
        Self {
            store,
            host,
            entries,
        }
    }

    pub(super) fn publish(&self, events: &Events, protocol: Protocol, data: Value) {
        events.publish_service(protocol.event(), &self.entries[&protocol].cursor, data);
    }

    async fn snapshot(&self, protocol: Protocol) -> Value {
        let entry = &self.entries[&protocol];
        let seq = entry.cursor.load(Ordering::Acquire);
        let mut state = if let Some(host) = &self.host {
            host.snapshot(Listener::Service(protocol)).await
                .unwrap_or_else(|| json!({"running":false,"status":"stopped","requestCount":0,"sessionCount":0}))
        } else {
            entry
                .local
                .as_ref()
                .expect("embedded server")
                .snapshot()
                .await
        };
        if protocol == Protocol::Snmp && state["running"] == false {
            state["ready"] = false.into();
            state["trapRunning"] = false.into();
            state["totalTraps"] = 0.into();
        }
        state["seq"] = seq.into();
        state
    }

    pub async fn running(&self) -> bool {
        for protocol in Protocol::ALL {
            if self.snapshot(protocol).await["running"] == true {
                return true;
            }
        }
        false
    }

    pub(super) async fn shutdown(&self) {
        for entry in self.entries.values() {
            let _guard = entry.saved.lock().await;
            if let Some(server) = &entry.local {
                let _ = server.stop().await;
            }
        }
    }

    pub async fn perform(&self, protocol: Protocol, op: Operation) -> Result<Value, Error> {
        if let Some(host) = &self.host {
            return host
                .service_operation(protocol, op)
                .await
                .map_err(Error::Invalid);
        }
        let server = self.entries[&protocol]
            .local
            .as_ref()
            .expect("embedded server");
        server.perform(op).await.map_err(Error::Invalid)
    }

    async fn transition(&self, protocol: Protocol, config: Option<Value>) -> Result<(), Error> {
        if let Some(host) = &self.host {
            match config {
                Some(input) => host.start_service(protocol, input).await,
                None => host.stop(Listener::Service(protocol)).await,
            }
        } else {
            let server = self.entries[&protocol]
                .local
                .as_ref()
                .expect("embedded server");
            match config {
                Some(input) => server.start(input).await,
                None => server.stop().await,
            }
        }
        .map_err(Error::Invalid)
    }

    async fn load(&self, protocol: Protocol, cached: &mut Option<Value>) -> Result<Value, Error> {
        if let Some(saved) = cached {
            return Ok(saved.clone());
        }
        let store = self.store.clone();
        let saved = tokio::task::spawn_blocking(move || {
            Document::load(&store, protocol).map(|doc| doc.public())
        })
        .await
        .map_err(anyhow::Error::from)??;
        *cached = Some(saved.clone());
        Ok(saved)
    }
}

impl Runtime {
    pub async fn service_config(&self, protocol: Protocol) -> Result<Value, Error> {
        let mut saved = self.services.entries[&protocol].saved.lock().await;
        self.services.load(protocol, &mut saved).await
    }

    pub async fn save_service_config(
        self: &Arc<Self>,
        protocol: Protocol,
        revision: u64,
        config: Value,
    ) -> Result<Value, Error> {
        let runtime = self.clone();
        tokio::spawn(async move {
            let services = &runtime.services;
            let mut saved = services.entries[&protocol].saved.lock().await;
            if *runtime.stopping.borrow() {
                return Err(Error::Stopping);
            }
            let current = services.load(protocol, &mut saved).await?;
            if current["revision"] != revision {
                return Err(Error::StaleRevision);
            }
            let state = services.snapshot(protocol).await;
            // While the process runs, the only editable field is the port of a
            // stopped Trap listener. Never replace the active manager's target.
            let port_only = protocol == Protocol::Snmp
                && config
                    .as_object()
                    .is_some_and(|o| o.len() == 1 && o.contains_key("port"));
            if state["running"] == true && !(port_only && state["trapRunning"] == false) {
                return Err(Error::Invalid("请先停止服务再修改配置".into()));
            }
            let config = if port_only {
                let mut next = current["config"].clone();
                next["port"] = config["port"].clone();
                next
            } else {
                config
            };
            let store = services.store.clone();
            // Keep the revision guard until the atomic replace finishes, even
            // when the HTTP client disconnects during validation or fsync.
            let updated = tokio::task::spawn_blocking(move || {
                let mut doc = Document::at_revision(&store, protocol, revision)?;
                doc.update(protocol, config)?;
                doc.save(&store, protocol)?;
                Ok::<_, Error>(doc.public())
            })
            .await
            .map_err(anyhow::Error::from)??;
            *saved = Some(updated.clone());
            Ok(updated)
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    pub async fn service_runtime(&self, protocol: Protocol) -> Value {
        let mut saved = self.services.entries[&protocol].saved.lock().await;
        let mut snapshot = self.services.snapshot(protocol).await;
        // Damaged credentials must not disconnect unrelated subscriptions.
        if let Ok(public) = self.services.load(protocol, &mut saved).await {
            snapshot["revision"] = public["revision"].clone();
        }
        snapshot
    }

    pub async fn set_snmp_trap_running(
        self: &Arc<Self>,
        revision: u64,
        running: bool,
    ) -> Result<Value, Error> {
        let runtime = self.clone();
        tokio::spawn(async move {
            let protocol = Protocol::Snmp;
            let services = &runtime.services;
            let mut saved = services.entries[&protocol].saved.lock().await;
            if *runtime.stopping.borrow() {
                return Err(Error::Stopping);
            }
            let current = services.load(protocol, &mut saved).await?;
            if current["revision"] != revision {
                return Err(Error::StaleRevision);
            }
            let mut state = services.snapshot(protocol).await;
            if state["ready"] != true {
                return Err(Error::Invalid("请先启动 SNMP 进程".into()));
            }
            if state["trapRunning"] != running {
                let action = if running {
                    SnmpAction::START_TRAP
                } else {
                    SnmpAction::STOP_TRAP
                };
                let input = json!({"port": current["config"]["port"]});
                services
                    .perform(protocol, Operation::Snmp(action, input))
                    .await?;
                state = services.snapshot(protocol).await;
            }
            state["revision"] = revision.into();
            Ok(state)
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    pub async fn set_service_running(
        self: &Arc<Self>,
        protocol: Protocol,
        revision: u64,
        running: bool,
    ) -> Result<Value, Error> {
        let runtime = self.clone();
        tokio::spawn(async move {
            let services = &runtime.services;
            let mut saved = services.entries[&protocol].saved.lock().await;
            if *runtime.stopping.borrow() {
                return Err(Error::Stopping);
            }
            if services.load(protocol, &mut saved).await?["revision"] != revision {
                return Err(Error::StaleRevision);
            }
            let mut snapshot = services.snapshot(protocol).await;
            if (snapshot["running"] == true) != running {
                let input = if running {
                    let store = services.store.clone();
                    Some(
                        tokio::task::spawn_blocking(move || {
                            Document::at_revision(&store, protocol, revision)?.launch()
                        })
                        .await
                        .map_err(anyhow::Error::from)??,
                    )
                } else {
                    None
                };
                services.transition(protocol, input).await?;
                snapshot = services.snapshot(protocol).await;
            }
            snapshot["revision"] = revision.into();
            Ok(snapshot)
        })
        .await
        .map_err(anyhow::Error::from)?
    }
}
