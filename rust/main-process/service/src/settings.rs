use crate::{Error, SyslogConfig};
use netnexus_log::FileSettings;
use netnexus_storage::Store;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, ops::Deref, sync::Arc};
use tokio::sync::Mutex;

const MAX_THEME_BYTES: usize = 64;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdatePreferences {
    pub auto_check_on_startup: bool,
    pub auto_download: bool,
}

impl Default for UpdatePreferences {
    fn default() -> Self {
        Self {
            auto_check_on_startup: true,
            auto_download: false,
        }
    }
}

#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Settings {
    pub(super) config: SyslogConfig,
    pub(super) revision: u64,
    pub theme: String,
    #[serde(default)]
    pub(super) updates: Saved<UpdatePreferences>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) seen_changelogs: BTreeSet<String>,
    #[serde(default, deserialize_with = "load_log_files")]
    pub logging: FileSettings,
    #[serde(default)]
    pub(super) ftp: Saved<netnexus_ftp::Config>,
    #[serde(default)]
    pub(super) tftp: Saved<netnexus_tftp::Config>,
}

fn load_log_files<'de, D: serde::Deserializer<'de>>(value: D) -> Result<FileSettings, D::Error> {
    let value = serde_json::Value::deserialize(value)?;
    let field = |name: &str| value[name].as_u64().and_then(|n| u32::try_from(n).ok());
    Ok(FileSettings::from_storage(
        field("logMaxSizeMb"),
        field("logMaxFiles"),
    ))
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

    pub async fn set_log_files(&self, logging: FileSettings) -> Result<(), Error> {
        let mut saved = self.current.lock().await;
        if saved.logging == logging {
            return Ok(());
        }
        let next = Settings {
            logging,
            ..saved.clone()
        };
        self.commit(&mut saved, next)
    }

    pub async fn set_theme(&self, theme: String) -> Result<String, Error> {
        if theme.len() > MAX_THEME_BYTES || theme.chars().any(char::is_control) {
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

    pub async fn changelog_seen(&self, version: &str) -> bool {
        self.current.lock().await.seen_changelogs.contains(version)
    }

    pub async fn mark_changelog_seen(&self, version: &'static str) -> Result<(), Error> {
        let mut saved = self.current.lock().await;
        if saved.seen_changelogs.contains(version) {
            return Ok(());
        }
        let mut next = saved.clone();
        next.seen_changelogs.insert(version.to_owned());
        self.commit(&mut saved, next)
    }

    pub async fn update_preferences(&self) -> (u64, UpdatePreferences) {
        let saved = self.current.lock().await;
        (saved.updates.revision, saved.updates.config)
    }

    pub async fn set_update_preferences(
        &self,
        revision: u64,
        config: UpdatePreferences,
    ) -> Result<(), Error> {
        let mut saved = self.current.lock().await;
        if revision != saved.updates.revision {
            return Err(Error::StaleRevision);
        }
        if config.auto_download && !config.auto_check_on_startup {
            return Err(Error::Invalid("自动下载需要先开启启动检查".into()));
        }
        let mut next = saved.clone();
        next.updates = Saved {
            config,
            revision: revision.checked_add(1).ok_or(Error::StaleRevision)?,
        };
        self.commit(&mut saved, next)
    }
}
