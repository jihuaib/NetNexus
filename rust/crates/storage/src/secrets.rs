//! Small, instance-local encrypted credential documents. The wrapping key is
//! owner-only and must be protected along with the instance directory.
use anyhow::{anyhow, ensure, Result};
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN},
    rand::{SecureRandom, SystemRandom},
};
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

#[derive(Clone)]
pub struct Secrets(PathBuf);

impl Secrets {
    pub fn new(directory: &Path) -> Self {
        Self(directory.to_owned())
    }

    fn key(&self, create: bool) -> Result<LessSafeKey> {
        let path = self.0.join("credentials.key");
        if create && !path.try_exists()? {
            let mut key = Zeroizing::new([0u8; 32]);
            SystemRandom::new()
                .fill(key.as_mut())
                .map_err(|_| anyhow!("无法生成凭据密钥"))?;
            let mut file = tempfile::NamedTempFile::new_in(&self.0)?;
            file.write_all(&key[..])?;
            file.as_file().sync_all()?;
            file.persist_noclobber(&path)?;
        }
        let metadata = fs::symlink_metadata(&path)?;
        ensure!(
            metadata.is_file() && metadata.len() == 32,
            "凭据密钥文件无效"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                metadata.permissions().mode() & 0o077 == 0,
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
        let path = self.0.join(name);
        if !path.try_exists()? {
            return Ok(Value::Array(Vec::new()));
        }
        let mut data = Zeroizing::new(fs::read(path)?);
        ensure!(data.len() >= NONCE_LEN, "凭据文件无效");
        let (nonce, body) = data.split_at_mut(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| anyhow!("凭据文件无效"))?;
        let plain = self
            .key(false)?
            .open_in_place(nonce, Aad::from(name.as_bytes()), body)
            .map_err(|_| anyhow!("无法解密凭据"))?;
        Ok(serde_json::from_slice(plain)?)
    }

    pub fn save(&self, ao: bool, profiles: &Value) -> Result<()> {
        let name = if ao { "tcp-ao.enc" } else { "tcp-md5.enc" };
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| anyhow!("无法获取随机数"))?;
        let mut data = Zeroizing::new(serde_json::to_vec(profiles)?);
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
