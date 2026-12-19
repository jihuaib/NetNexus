use crate::access::secret;
use anyhow::{Context, Result};
use netnexus_syslog::Config;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Settings {
    pub config: Config,
    pub revision: u64,
    pub theme: String,
}

pub struct Store {
    directory: PathBuf,
    _lock: File,
}

impl Store {
    pub fn open(directory: PathBuf) -> Result<(Self, Settings)> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&directory)?;
        let lock = File::options()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(directory.join("instance.lock"))?;
        lock.try_lock().context("数据目录已被占用或无法锁定")?;
        let settings: Settings = match fs::read(directory.join("settings.json")) {
            Ok(data) => serde_json::from_slice(&data).context("无法读取 settings.json")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => return Err(e.into()),
        };
        settings.config.validate().map_err(anyhow::Error::msg)?;
        Ok((
            Self {
                directory,
                _lock: lock,
            },
            settings,
        ))
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(&self.directory)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    }

    pub fn save(&self, settings: &Settings) -> Result<()> {
        self.write(
            &self.directory.join("settings.json"),
            &serde_json::to_vec_pretty(settings)?,
        )
    }

    pub fn server_code(&self) -> Result<String> {
        // Rotate at every launch. Never place this credential in argv, stdout, or a URL.
        let code = secret();
        self.write(&self.directory.join("access-token"), code.as_bytes())?;
        Ok(code)
    }
}
