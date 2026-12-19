//! JSON configuration shared by the stopped service and the running speaker.
//! Drop the current owner before opening its replacement in another process.
use crate::config::{config_key, Config};
use anyhow::{ensure, Context as _, Result};
use netnexus_storage::Store;
use serde_json::{Map, Value};
use std::path::Path;

pub struct BgpSettings {
    store: Store,
    documents: Map<String, Value>,
}

impl BgpSettings {
    pub fn new(directory: &Path) -> Result<Self> {
        let store = Store::open(directory.join("bgp"))?;
        let documents = store.load()?;
        Ok(Self { store, documents })
    }

    pub(super) fn directory(&self) -> &Path {
        self.store.directory()
    }

    pub(super) fn speaker_config(&self) -> Result<Config> {
        Config::parse(self.documents.get("BgpConfig").context("请先配置 BGP")?)
    }

    pub fn get(&self, key: &str) -> Value {
        if !config_key(key) {
            return Value::Null;
        }
        self.documents.get(key).cloned().unwrap_or_default()
    }

    pub fn save(&mut self, key: &str, value: &Value) -> Result<Value> {
        ensure!(config_key(key), "不支持的 BGP 配置项");
        ensure!(value.is_object(), "配置必须为对象");
        if key == "BgpConfig" {
            Config::parse(value)?;
        }
        let mut next = self.documents.clone();
        let mut config = value.clone();
        if config.get("routeWorkspace").is_none() {
            if let Some(workspace) = next.get(key).and_then(|v| v.get("routeWorkspace")) {
                config["routeWorkspace"] = workspace.clone();
            }
        }
        next.insert(key.to_string(), config);
        self.store.save(&next)?;
        self.documents = next;
        Ok(Value::Null)
    }
}
