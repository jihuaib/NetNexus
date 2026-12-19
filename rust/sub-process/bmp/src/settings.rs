//! BMP configuration is available without opening the collector's route catalog.
use crate::normalize;
use anyhow::Result;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub struct BmpSettings {
    pub(crate) directory: PathBuf,
    config: Arc<Mutex<Value>>,
}

impl BmpSettings {
    pub fn new(directory: &Path) -> Result<Self> {
        let directory = directory.join("bmp");
        fs::create_dir_all(&directory)?;
        let path = directory.join("config.json");
        let config = if path.try_exists()? {
            serde_json::from_slice(&fs::read(path)?)?
        } else {
            json!({})
        };
        Ok(Self {
            directory,
            config: Arc::new(Mutex::new(normalize(&config)?)),
        })
    }

    pub fn get(&self) -> Value {
        self.config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn save(&self, config: &Value) -> Result<Value> {
        let config = normalize(config)?;
        let mut current = self.config.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = self.directory.join("config.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&config)?)?;
        fs::rename(tmp, self.directory.join("config.json"))?;
        *current = config.clone();
        Ok(config)
    }
}
