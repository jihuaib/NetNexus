//! Small, instance-local encrypted credential documents. The wrapping key is
//! owner-only and must be protected along with the instance directory.
use anyhow::{anyhow, ensure, Result};
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN},
    rand::{SecureRandom, SystemRandom},
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const KEY_BYTES: usize = 32;
#[cfg(unix)]
const GROUP_OR_OTHER_PERMISSIONS: u32 = 0o077;

// Never use a client-provided path as an encrypted document name or associated data.
#[derive(Clone, Copy)]
pub enum ToolFile {
    History,
    Connections,
    Calculator,
}

impl ToolFile {
    fn name(self) -> &'static str {
        match self {
            Self::History => "tools-history.enc",
            Self::Connections => "tools-http.enc",
            Self::Calculator => "tools-calculator.enc",
        }
    }
}

#[derive(Clone)]
pub struct Secrets(PathBuf);

impl Secrets {
    pub fn new(directory: &Path) -> Self {
        Self(directory.to_owned())
    }

    fn key(&self, create: bool) -> Result<LessSafeKey> {
        let path = self.0.join("credentials.key");
        if create && !path.try_exists()? {
            let mut key = Zeroizing::new([0u8; KEY_BYTES]);
            SystemRandom::new()
                .fill(key.as_mut())
                .map_err(|_| anyhow!("无法生成凭据密钥"))?;
            let mut file = tempfile::NamedTempFile::new_in(&self.0)?;
            file.write_all(&key[..])?;
            file.as_file().sync_all()?;
            // Another service task may have created the shared key concurrently.
            if let Err(error) = file.persist_noclobber(&path) {
                if error.error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(error.into());
                }
            }
        }
        let metadata = fs::symlink_metadata(&path)?;
        ensure!(
            metadata.is_file() && metadata.len() == KEY_BYTES as u64,
            "凭据密钥文件无效"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                metadata.permissions().mode() & GROUP_OR_OTHER_PERMISSIONS == 0,
                "凭据密钥文件权限必须为 0600"
            );
        }
        let key = Zeroizing::new(fs::read(path)?);
        Ok(LessSafeKey::new(
            UnboundKey::new(&AES_256_GCM, &key).map_err(|_| anyhow!("凭据密钥无效"))?,
        ))
    }

    pub fn load(&self, ao: bool) -> Result<Value> {
        let name = if ao { "tcp-ao.enc" } else { "tcp-md5.enc" };
        Ok(self.read(name)?.unwrap_or_else(|| Value::Array(Vec::new())))
    }

    pub fn load_grpc(&self, server: bool) -> Result<Option<Value>> {
        self.read(if server {
            "grpc-server.enc"
        } else {
            "grpc-client.enc"
        })
    }

    pub fn save_grpc(&self, server: bool, config: &Value) -> Result<()> {
        self.write(
            if server {
                "grpc-server.enc"
            } else {
                "grpc-client.enc"
            },
            config,
        )
    }

    pub fn load_netconf<T: DeserializeOwned + Default>(&self) -> Result<T> {
        Ok(self.read("netconf-profiles.enc")?.unwrap_or_default())
    }

    pub fn save_netconf(&self, profiles: &impl Serialize) -> Result<()> {
        self.write("netconf-profiles.enc", profiles)
    }

    pub fn load_ftp<T: DeserializeOwned + Default>(&self) -> Result<T> {
        Ok(self.read("ftp-users.enc")?.unwrap_or_default())
    }

    pub fn save_ftp(&self, users: &impl Serialize) -> Result<()> {
        self.write("ftp-users.enc", users)
    }

    pub(super) fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>> {
        let path = self.0.join(name);
        if !path.try_exists()? {
            return Ok(None);
        }
        let mut data = Zeroizing::new(fs::read(path)?);
        ensure!(data.len() >= NONCE_LEN, "凭据文件无效");
        let (nonce, body) = data.split_at_mut(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| anyhow!("凭据文件无效"))?;
        let plain = self
            .key(false)?
            .open_in_place(nonce, Aad::from(name.as_bytes()), body)
            .map_err(|_| anyhow!("无法解密凭据"))?;
        Ok(Some(serde_json::from_slice(plain)?))
    }

    pub fn save(&self, ao: bool, profiles: &Value) -> Result<()> {
        let name = if ao { "tcp-ao.enc" } else { "tcp-md5.enc" };
        self.write(name, profiles)
    }

    pub fn load_tool<T: DeserializeOwned + Default>(&self, file: ToolFile) -> Result<T> {
        Ok(self.read(file.name())?.unwrap_or_default())
    }

    pub fn save_tool(&self, file: ToolFile, data: &impl Serialize) -> Result<()> {
        self.write(file.name(), data)
    }

    pub(super) fn write(&self, name: &str, contents: &impl Serialize) -> Result<()> {
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| anyhow!("无法获取随机数"))?;
        let mut data = Zeroizing::new(serde_json::to_vec(contents)?);
        self.key(true)?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(name.as_bytes()),
                &mut *data,
            )
            .map_err(|_| anyhow!("无法加密凭据"))?;
        let mut file = tempfile::NamedTempFile::new_in(&self.0)?;
        file.write_all(&nonce)?;
        file.write_all(&data)?;
        file.as_file().sync_all()?;
        file.persist(self.0.join(name))?;
        Ok(())
    }
}
