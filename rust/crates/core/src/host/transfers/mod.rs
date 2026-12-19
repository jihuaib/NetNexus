//! Listener ownership, authorized roots and independent configuration revisions
//! are scoped to the service, irrespective of the currently open Vue tabs.
mod roots;
mod users;

use super::{events::Events, settings::Saved, Listener, ProtocolHost, Runtime, Settings};
use crate::Error;
use netnexus_ftp::Ftp;
use netnexus_storage::Secrets;
use netnexus_tftp::Tftp;
use roots::Roots;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};
use tokio::sync::watch;

pub use roots::TransferAccess;
pub use users::{FtpUser, FtpUserChange};

#[derive(Clone, Copy)]
pub enum Transfer {
    Ftp,
    Tftp,
}

impl Transfer {
    fn revision(self, saved: &Settings) -> u64 {
        match self {
            Self::Ftp => saved.ftp.revision,
            Self::Tftp => saved.tftp.revision,
        }
    }

    fn config(self, saved: &Settings) -> Value {
        match self {
            Self::Ftp => json!(saved.ftp),
            Self::Tftp => json!(saved.tftp),
        }
    }
}

pub struct Transfers {
    host: Option<Arc<dyn ProtocolHost>>,
    roots: Roots,
    secrets: Secrets,
    ftp: Ftp,
    ftp_seq: Arc<AtomicU64>,
    tftp: Tftp,
    tftp_seq: Arc<AtomicU64>,
}

impl Transfers {
    pub(super) fn new(
        directory: &Path,
        access: TransferAccess,
        loopback: bool,
        host: Option<Arc<dyn ProtocolHost>>,
        events: &Events,
        stop: watch::Receiver<bool>,
    ) -> anyhow::Result<Self> {
        let ftp = Ftp::new(loopback);
        let tftp = Tftp::new(loopback);
        Ok(Self {
            host,
            roots: Roots::new(directory, access)?,
            secrets: Secrets::new(directory),
            ftp_seq: events.transfer("ftp:event", ftp.subscribe(), stop.clone()),
            tftp_seq: events.transfer("tftp:event", tftp.subscribe(), stop),
            ftp,
            tftp,
        })
    }

    pub fn server_root(&self) -> Option<&Path> {
        self.roots.server()
    }

    pub fn select_directory(&self, path: PathBuf) -> anyhow::Result<PathBuf> {
        self.roots.select(path)
    }

    pub(super) fn publish(&self, events: &Events, listener: Listener, data: Value) {
        match listener {
            Listener::Ftp => events.publish_transfer("ftp:event", &self.ftp_seq, data),
            Listener::Tftp => events.publish_transfer("tftp:event", &self.tftp_seq, data),
            Listener::Syslog => unreachable!(),
        }
    }

    async fn snapshot(&self, protocol: Transfer, revision: u64) -> Value {
        let cursor = match protocol {
            Transfer::Ftp => &self.ftp_seq,
            Transfer::Tftp => &self.tftp_seq,
        }
        .load(Ordering::Acquire);
        let remote = match &self.host {
            Some(host) => host.snapshot(protocol.into()).await,
            None => None,
        };
        let mut state = if let Some(state) = remote {
            state
        } else {
            match protocol {
                Transfer::Ftp => self.ftp.snapshot().await,
                Transfer::Tftp => self.tftp.snapshot().await,
            }
        };
        state["seq"] = cursor.into();
        state["revision"] = revision.into();
        state
    }

    async fn active(&self, protocol: Transfer) -> bool {
        self.snapshot(protocol, 0).await["running"] == true
    }

    pub async fn running(&self) -> bool {
        self.active(Transfer::Ftp).await || self.active(Transfer::Tftp).await
    }

    pub async fn clients(&self) -> Value {
        if let Some(host) = &self.host {
            if let Some(clients) = host.clients().await {
                return clients;
            }
        }
        self.ftp.clients().await
    }

    pub async fn history(&self) -> Value {
        if let Some(host) = &self.host {
            if let Some(history) = host.transfers().await {
                return history;
            }
        }
        self.tftp.transfers().await
    }

    pub async fn clear_history(&self) {
        if let Some(host) = &self.host {
            return host.clear(Listener::Tftp).await;
        }
        self.tftp.clear().await
    }

    pub(super) async fn shutdown(&self) {
        let _ = tokio::join!(self.ftp.stop(), self.tftp.stop());
    }
}

impl Runtime {
    pub async fn transfer_config(&self, protocol: Transfer) -> Value {
        protocol.config(&*self.settings.lock().await)
    }

    pub async fn save_transfer_config(
        &self,
        protocol: Transfer,
        revision: u64,
        config: Value,
    ) -> Result<Value, Error> {
        let mut saved = self.settings.current.lock().await;
        if *self.stopping.borrow() {
            return Err(Error::Stopping);
        }
        if protocol.revision(&saved) != revision {
            return Err(Error::StaleRevision);
        }
        if self.transfers.active(protocol).await {
            return Err(Error::TransferActive);
        }
        let revision = revision.checked_add(1).ok_or(Error::StaleRevision)?;
        let mut next = saved.clone();
        match protocol {
            Transfer::Ftp => {
                let config: netnexus_ftp::Config = serde_json::from_value(config)
                    .map_err(|_| Error::Invalid("FTP 配置无效".into()))?;
                config.validate().map_err(Error::Invalid)?;
                next.ftp = Saved { config, revision };
            }
            Transfer::Tftp => {
                let config: netnexus_tftp::Config = serde_json::from_value(config)
                    .map_err(|_| Error::Invalid("TFTP 配置无效".into()))?;
                config.validate().map_err(Error::Invalid)?;
                self.transfers
                    .roots
                    .open(
                        &config.root_dir,
                        config.root_dir == saved.tftp.config.root_dir,
                    )
                    .await?;
                next.tftp = Saved { config, revision };
            }
        }
        self.settings.commit(&mut saved, next)?;
        Ok(protocol.config(&saved))
    }

    pub async fn transfer_runtime(&self, protocol: Transfer) -> Value {
        let saved = self.settings.lock().await;
        self.transfers
            .snapshot(protocol, protocol.revision(&saved))
            .await
    }

    pub async fn set_transfer_running(
        self: &Arc<Self>,
        protocol: Transfer,
        revision: u64,
        running: bool,
        user: Option<FtpUser>,
    ) -> Result<Value, Error> {
        // Keep the lock through binding and cleanup even if the HTTP caller disconnects.
        let runtime = self.clone();
        tokio::spawn(async move {
            let saved = runtime.settings.lock().await;
            if *runtime.stopping.borrow() {
                return Err(Error::Stopping);
            }
            if protocol.revision(&saved) != revision {
                return Err(Error::StaleRevision);
            }
            let transfers = &runtime.transfers;
            if transfers.active(protocol).await != running {
                match (protocol, running) {
                    (Transfer::Ftp, true) => {
                        let user = user.ok_or_else(|| Error::Invalid("请选择 FTP 用户".into()))?;
                        let (user, root) =
                            user.resolve(&transfers.secrets, &transfers.roots).await?;
                        let config = saved.ftp.config.clone();
                        match &transfers.host {
                            Some(host) => host.start_ftp(config, user).await,
                            None => transfers.ftp.start_in(config, user, root).await,
                        }
                    }
                    (Transfer::Tftp, true) => {
                        let config = saved.tftp.config.clone();
                        config.validate().map_err(Error::Invalid)?;
                        let root = transfers.roots.open(&config.root_dir, true).await?;
                        match &transfers.host {
                            Some(host) => host.start_tftp(config).await,
                            None => transfers.tftp.start_in(config, root).await,
                        }
                    }
                    (_, false) => match &transfers.host {
                        Some(host) => host.stop(protocol.into()).await,
                        None => match protocol {
                            Transfer::Ftp => transfers.ftp.stop().await,
                            Transfer::Tftp => transfers.tftp.stop().await,
                        },
                    },
                }
                .map_err(Error::Invalid)?;
            }
            Ok(transfers.snapshot(protocol, revision).await)
        })
        .await
        .map_err(anyhow::Error::from)?
    }
}
