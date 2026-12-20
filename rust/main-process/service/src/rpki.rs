//! Manage the persistent RPKI configuration and the single owner of the
//! database. A stopped cache exposes only Router Key maintenance.
use crate::{events::Events, settings::Saved, Error, Listener, Runtime};
use netnexus_rpki::{Operation, Server, EVENT, STOPPED};
use netnexus_storage::{Secrets, ServiceFile, Store};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use tokio::sync::{watch, Mutex};

pub(super) struct Rpki {
    store: Arc<Store>,
    local: Option<Server>,
    gate: Mutex<()>,
    failure: std::sync::Mutex<Option<Value>>,
    cursor: Arc<AtomicU64>,
    generation: AtomicU64,
}

impl Rpki {
    pub fn new(
        store: Arc<Store>,
        loopback: bool,
        embedded: bool,
        events: &Events,
        stop: watch::Receiver<bool>,
    ) -> Self {
        let cursor = Arc::new(AtomicU64::new(0));
        let local = embedded.then(|| {
            let server = Server::new(store.directory(), loopback);
            events.service(EVENT, server.subscribe(), stop, cursor.clone());
            server
        });
        Self {
            store,
            local,
            gate: Mutex::default(),
            failure: Default::default(),
            cursor,
            generation: AtomicU64::new(0),
        }
    }

    pub fn publish(&self, events: &Events, data: Value) {
        if data["type"] == "runtime" && data["data"]["unexpected"] == true {
            *self.failure.lock().unwrap() = Some(data["data"].clone());
        }
        events.publish_service(EVENT, &self.cursor, data);
    }

    async fn load(&self) -> Result<Saved<Value>, Error> {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || {
            let mut doc: Saved<Value> = store.load_service(ServiceFile::Rpki)?;
            if doc.config.is_null() {
                doc.config = json!({});
            }
            doc.config = netnexus_rpki::normalize(&doc.config).map_err(invalid)?;
            Ok(doc)
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    pub async fn shutdown(&self) {
        let _guard = self.gate.lock().await;
        if let Some(server) = &self.local {
            server.stop().await;
        }
    }
}

fn invalid(error: anyhow::Error) -> Error {
    Error::Invalid(error.to_string())
}

impl Runtime {
    pub fn rpki_lost(&self) {
        // EOF can race the host's shutdown signal after a terminal event.
        // Retain the more specific listener failure until the next start.
        if self.rpki.failure.lock().unwrap().is_none() {
            let data = json!({
                "running":false, "unexpected":true, "code":"RPKI_WORKER_EXIT",
                "reason":"RPKI 子进程异常退出，服务已停止"
            });
            self.rpki
                .publish(&self.events, json!({"type":"runtime","data":data}));
        }
    }

    pub async fn reap_rpki(&self) {
        let _guard = self.rpki.gate.lock().await;
        if self.rpki.failure.lock().unwrap().is_some() {
            if let Some(host) = &self.host {
                let _ = host.stop(Listener::Rpki).await;
            }
        }
    }

    async fn rpki_state(&self) -> Value {
        let seq = self.rpki.cursor.load(Ordering::Acquire);
        let mut state = if let Some(host) = &self.host {
            host.snapshot(Listener::Rpki)
                .await
                .unwrap_or_else(|| json!({"running":false}))
        } else {
            self.rpki.local.as_ref().unwrap().snapshot().await
        };
        if state["running"] != true {
            if let Some(failure) = self.rpki.failure.lock().unwrap().as_ref() {
                state = failure.clone();
            }
        }
        state["seq"] = seq.into();
        state
    }

    pub async fn rpki_running(&self) -> bool {
        self.rpki_state().await["running"] == true
    }

    pub async fn rpki_runtime(&self) -> Value {
        let _guard = self.rpki.gate.lock().await;
        let mut state = self.rpki_state().await;
        if let Ok(doc) = self.rpki.load().await {
            state["revision"] = doc.revision.into();
        }
        state
    }

    pub async fn rpki_config(
        self: &Arc<Self>,
        update: Option<(u64, Value)>,
    ) -> Result<Value, Error> {
        let runtime = self.clone();
        tokio::spawn(async move {
            let rpki = &runtime.rpki;
            let _guard = rpki.gate.lock().await;
            if *runtime.stopping.borrow() {
                return Err(Error::Stopping);
            }
            let mut doc = rpki.load().await?;
            if let Some((expected, input)) = update {
                if expected != doc.revision {
                    return Err(Error::StaleRevision);
                }
                if runtime.rpki_running().await {
                    return Err(Error::Invalid("请先停止 RPKI 再修改配置".into()));
                }
                doc.revision = expected.checked_add(1).ok_or(Error::StaleRevision)?;
                doc.config = netnexus_rpki::normalize(&input).map_err(invalid)?;
                let store = rpki.store.clone();
                doc = tokio::task::spawn_blocking(move || {
                    netnexus_routing::rpki_credentials(
                        &Secrets::new(store.directory()),
                        &doc.config,
                    )
                    .map_err(invalid)?;
                    store.save_service(ServiceFile::Rpki, &doc)?;
                    Ok::<_, Error>(doc)
                })
                .await
                .map_err(anyhow::Error::from)??;
                rpki.publish(
                    &runtime.events,
                    json!({"type":"runtime","data":{"running":false,"revision":doc.revision}}),
                );
            }
            Ok(json!(doc))
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    pub(super) async fn stop_rpki(&self) -> Result<(), Error> {
        if let Some(host) = &self.host {
            host.stop(Listener::Rpki).await.map_err(Error::Invalid)?;
        } else {
            self.rpki.local.as_ref().unwrap().stop().await;
        }
        Ok(())
    }

    pub async fn set_rpki_running(
        self: &Arc<Self>,
        running: bool,
        revision: u64,
    ) -> Result<Value, Error> {
        let runtime = self.clone();
        tokio::spawn(async move {
            let rpki = &runtime.rpki;
            let _guard = rpki.gate.lock().await;
            if *runtime.stopping.borrow() {
                return Err(Error::Stopping);
            }
            let doc = rpki.load().await?;
            if revision != doc.revision {
                return Err(Error::StaleRevision);
            }
            let state = runtime.rpki_state().await;
            if running && state["running"] != true {
                if state["unexpected"] == true {
                    // A failed listener may still be draining its last client.
                    let _ = runtime.stop_rpki().await;
                }
                let secrets = Secrets::new(rpki.store.directory());
                let input = tokio::task::spawn_blocking(move || {
                    let auth = netnexus_routing::rpki_credentials(&secrets, &doc.config)?;
                    Ok::<_, anyhow::Error>(json!({"config":doc.config,"auth":auth}))
                })
                .await
                .map_err(anyhow::Error::from)?
                .map_err(invalid)?;
                if let Some(host) = &runtime.host {
                    host.start_rpki(input).await
                } else {
                    rpki.local.as_ref().unwrap().start(input).await
                }
                .map_err(Error::Invalid)?;
                rpki.generation.fetch_add(1, Ordering::AcqRel);
                *rpki.failure.lock().unwrap() = None;
            } else if !running && state["running"] == true {
                runtime.stop_rpki().await?;
            }
            let mut state = runtime.rpki_state().await;
            state["revision"] = revision.into();
            Ok(state)
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    pub(super) async fn rpki_call(&self, op: Operation, input: Value) -> Result<Value, Error> {
        if let Some(host) = &self.host {
            host.rpki_operation(op, input).await
        } else {
            self.rpki.local.as_ref().unwrap().perform(op, input).await
        }
        .map_err(Error::Invalid)
    }

    pub fn rpki_generation(&self) -> u64 {
        self.rpki.generation.load(Ordering::Acquire)
    }

    pub async fn rpki_operation(
        self: &Arc<Self>,
        op: Operation,
        input: Value,
        generation: u64,
    ) -> Result<Value, Error> {
        let runtime = self.clone();
        tokio::spawn(async move {
            let rpki = &runtime.rpki;
            let guard = rpki.gate.lock().await;
            if *runtime.stopping.borrow() {
                return Err(Error::Stopping);
            }
            if !runtime.rpki_running().await {
                if op == Operation::Clients {
                    return Ok(json!([]));
                }
                if !op.is_router_key() {
                    return Err(Error::Invalid(STOPPED.into()));
                }
                let result = netnexus_rpki::offline_keys(rpki.store.directory(), op, input)
                    .await
                    .map_err(Error::Invalid)?;
                if op != Operation::RouterKeys {
                    rpki.publish(&runtime.events, json!({"type":op.topic()}));
                }
                return Ok(result);
            }
            if generation != runtime.rpki_generation() {
                return Err(Error::Invalid("RPKI 已重新启动，请重试".into()));
            }
            // Do not serialize the shutdown path behind a multi-gigabyte import.
            drop(guard);
            runtime.rpki_call(op, input).await
        })
        .await
        .map_err(anyhow::Error::from)?
    }
}

mod profiles;
