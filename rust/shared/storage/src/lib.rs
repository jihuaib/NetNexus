//! Exclusive instance directory and atomic file replacement.
mod secrets;
mod services;
use anyhow::{Context, Result};
pub use secrets::{Secrets, ToolFile};
use serde::{de::DeserializeOwned, Serialize};
pub use services::ServiceFile;
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};

pub struct Store {
    directory: PathBuf,
    _lock: File,
}

impl Store {
    pub fn open(directory: PathBuf) -> Result<Self> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            const OWNER_DIRECTORY_MODE: u32 = 0o700;
            builder.mode(OWNER_DIRECTORY_MODE);
        }
        builder.create(&directory)?;
        let lock = File::options()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(directory.join("instance.lock"))?;
        lock.try_lock().context("数据目录已被占用或无法锁定")?;
        Ok(Self {
            directory,
            _lock: lock,
        })
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn load<T: Default + DeserializeOwned>(&self) -> Result<T> {
        self.read_settings("settings.json")
    }

    pub fn load_external_access<T: Default + DeserializeOwned>(&self) -> Result<T> {
        self.read_settings("external-access.json")
    }

    fn read_settings<T: Default + DeserializeOwned>(&self, file: &str) -> Result<T> {
        match fs::read(self.directory.join(file)) {
            Ok(data) => serde_json::from_slice(&data).with_context(|| format!("无法读取 {file}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
            Err(e) => Err(e.into()),
        }
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(&self.directory)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    }

    pub fn save(&self, settings: &impl Serialize) -> Result<()> {
        self.write(
            &self.directory.join("settings.json"),
            &serde_json::to_vec_pretty(settings)?,
        )
    }

    pub fn save_external_access(&self, settings: &impl Serialize) -> Result<()> {
        self.write(
            &self.directory.join("external-access.json"),
            &serde_json::to_vec_pretty(settings)?,
        )
    }

    pub fn write_access_code(&self, code: &str) -> Result<()> {
        self.write(&self.directory.join("access-token"), code.as_bytes())
    }
}
