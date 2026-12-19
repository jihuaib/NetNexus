use crate::{Error, SyslogConfig};
use netnexus_storage::Store;
use serde::{Deserialize, Serialize};
use std::{ops::Deref, sync::Arc};
use tokio::sync::Mutex;

#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Settings {
    pub(super) config: SyslogConfig,
    pub(super) revision: u64,
    pub theme: String,
    #[serde(default)]
    pub(super) ftp: Saved<netnexus_ftp::Config>,
    #[serde(default)]
    pub(super) tftp: Saved<netnexus_tftp::Config>,
}

#[derive(Default, Serialize, Deserialize, Clone)]
pub(super) struct Saved<T> {
    pub config: T,
    pub revision: u64,
}

/// The same guard serializes configuration writes and protocol startup.
/// External callers can read a consistent snapshot but cannot bypass persistence.
pub struct Configuration {
    pub(super) current: Mutex<Settings>,
    store: Arc<Store>,
}

impl Configuration {
    pub(super) fn load(store: Arc<Store>) -> anyhow::Result<Self> {
        let settings: Settings = store.load()?;
        settings.config.validate().map_err(anyhow::Error::msg)?;
        Ok(Self {
            current: Mutex::new(settings),
            store,
        })
    }

    pub async fn lock(&self) -> impl Deref<Target = Settings> + '_ {
        self.current.lock().await
    }

    pub(super) fn commit(&self, saved: &mut Settings, next: Settings) -> Result<(), Error> {
        self.store.save(&next)?;
        *saved = next;
        Ok(())
    }

    pub async fn set_theme(&self, theme: String) -> Result<String, Error> {
        if theme.len() > 64 || theme.chars().any(char::is_control) {
            return Err(Error::Invalid("主题名称无效".into()));
        }
        let mut saved = self.current.lock().await;
        let next = Settings {
            theme,
            ..saved.clone()
        };
        self.commit(&mut saved, next)?;
        Ok(saved.theme.clone())
    }
}
