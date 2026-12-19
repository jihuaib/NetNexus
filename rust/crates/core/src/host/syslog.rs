use super::{Listener, Runtime, Settings};
use crate::{Error, SyslogConfig};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Serialize)]
pub struct SavedConfig {
    pub config: SyslogConfig,
    pub revision: u64,
}

impl From<&Settings> for SavedConfig {
    fn from(settings: &Settings) -> Self {
        Self {
            config: settings.config.clone(),
            revision: settings.revision,
        }
    }
}

impl Runtime {
    pub async fn syslog_config(&self) -> SavedConfig {
        SavedConfig::from(&*self.settings.lock().await)
    }

    pub async fn set_syslog_config(
        &self,
        revision: u64,
        config: SyslogConfig,
    ) -> Result<SavedConfig, Error> {
        config.validate().map_err(Error::Invalid)?;
        let mut saved = self.settings.current.lock().await;
        if saved.revision != revision {
            return Err(Error::StaleRevision);
        }
        if self.running().await {
            return Err(Error::ReceiverActive);
        }
        let next = Settings {
            config,
            revision: revision.checked_add(1).ok_or(Error::StaleRevision)?,
            ..saved.clone()
        };
        self.settings.commit(&mut saved, next)?;
        Ok(SavedConfig::from(&*saved))
    }

    pub async fn running(&self) -> bool {
        self.state().await["running"] == true
    }

    async fn state(&self) -> Value {
        if let Some(host) = &self.host {
            if let Some(state) = host.snapshot(Listener::Syslog).await {
                return state;
            }
        }
        self.syslog.snapshot().await
    }

    async fn snapshot(&self, revision: u64) -> Value {
        let seq = self.events.sequence();
        let mut snapshot = self.state().await;
        snapshot["seq"] = seq.into();
        snapshot["revision"] = revision.into();
        snapshot
    }

    pub async fn syslog_runtime(&self) -> Value {
        let saved = self.settings.lock().await;
        self.snapshot(saved.revision).await
    }

    pub async fn set_running(
        self: &Arc<Self>,
        revision: u64,
        running: bool,
    ) -> Result<Value, Error> {
        // A disconnect must not interrupt a transition after its sockets were bound.
        let runtime = self.clone();
        tokio::spawn(async move {
            let saved = runtime.settings.lock().await;
            if *runtime.stopping.borrow() {
                return Err(Error::Stopping);
            }
            if saved.revision != revision {
                return Err(Error::StaleRevision);
            }
            if runtime.running().await != running {
                match (&runtime.host, running) {
                    (Some(host), true) => host.start_syslog(saved.config.clone()).await,
                    (Some(host), false) => host.stop(Listener::Syslog).await,
                    (None, true) => runtime.syslog.start(saved.config.clone()).await.map(|_| ()),
                    (None, false) => runtime.syslog.stop().await.map(|_| ()),
                }
                .map_err(Error::Invalid)?;
            }
            Ok(runtime.snapshot(saved.revision).await)
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    pub async fn messages(&self, page: u32, size: u32) -> Value {
        if let Some(host) = &self.host {
            if let Some(messages) = host.messages(page, size).await {
                return messages;
            }
        }
        self.syslog.list(json!({"page":page,"pageSize":size})).await
    }

    pub async fn message(&self, id: u64) -> Option<Value> {
        if let Some(host) = &self.host {
            return host.message(id).await;
        }
        self.syslog.detail(id).await
    }

    pub async fn clear_messages(&self) -> Value {
        if let Some(host) = &self.host {
            host.clear(Listener::Syslog).await;
            return Value::Null;
        }
        self.syslog.clear().await
    }
}
