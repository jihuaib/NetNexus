use super::{roots::Roots, Transfers};
use crate::{Error, FtpUser, Runtime};
use netnexus_ftp::User;
use netnexus_transfer_fs::Root;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::ops::RangeInclusive;

const DEFAULT_USER_LIMIT: usize = 10;
const USER_LIMITS: RangeInclusive<usize> = DEFAULT_USER_LIMIT..=1000;

#[derive(Serialize, Deserialize)]
struct Record {
    username: String,
    root_dir: String,
    password: String,
}

#[derive(Serialize, Deserialize)]
struct Accounts {
    revision: u64,
    limit: usize,
    users: Vec<Record>,
}

impl Default for Accounts {
    fn default() -> Self {
        Self {
            revision: 0,
            limit: DEFAULT_USER_LIMIT,
            users: vec![],
        }
    }
}

pub enum FtpUserChange {
    Save(FtpUser),
    Delete(String),
    Limit(usize),
}

impl Accounts {
    fn public(&self) -> Value {
        let users: Vec<_> = self
            .users
            .iter()
            .map(|u| {
                json!({
                    "username": u.username, "rootDir": u.root_dir
                })
            })
            .collect();
        json!({"revision": self.revision, "maxFtpUser": self.limit, "users": users})
    }

    async fn resolve(&self, roots: &Roots, input: FtpUser) -> Result<(User, Root), Error> {
        let saved = self
            .users
            .iter()
            .find(|u| u.username == input.username && u.root_dir == input.root_dir);
        let user = User {
            username: input.username,
            root_dir: input.root_dir,
            password: if input.password.is_empty() {
                saved
                    .ok_or_else(|| Error::Invalid("请填写 FTP 密码".into()))?
                    .password
                    .clone()
            } else {
                input.password
            },
        };
        user.validate().map_err(Error::Invalid)?;
        let root = roots.open(&user.root_dir, saved.is_some()).await?;
        Ok((user, root))
    }
}

impl Transfers {
    pub(super) async fn resolve_user(&self, input: FtpUser) -> Result<(User, Root), Error> {
        self.secrets
            .load_ftp::<Accounts>()?
            .resolve(&self.roots, input)
            .await
    }
}

impl Runtime {
    pub async fn ftp_users(&self) -> Result<Value, Error> {
        let _guard = self.settings.lock().await;
        Ok(self.transfers.secrets.load_ftp::<Accounts>()?.public())
    }

    pub async fn change_ftp_users(
        &self,
        revision: u64,
        change: FtpUserChange,
    ) -> Result<Value, Error> {
        let _guard = self.settings.lock().await;
        if *self.stopping.borrow() {
            return Err(Error::Stopping);
        }
        let secrets = &self.transfers.secrets;
        let mut accounts: Accounts = secrets.load_ftp()?;
        if accounts.revision != revision {
            return Err(Error::StaleRevision);
        }
        match change {
            FtpUserChange::Save(input) => {
                let (user, _) = accounts.resolve(&self.transfers.roots, input).await?;
                let record = Record {
                    username: user.username,
                    root_dir: user.root_dir,
                    password: user.password,
                };
                if let Some(old) = accounts
                    .users
                    .iter_mut()
                    .find(|u| u.username == record.username)
                {
                    *old = record;
                } else {
                    accounts.users.push(record);
                    let excess = accounts.users.len().saturating_sub(accounts.limit);
                    accounts.users.drain(..excess);
                }
            }
            FtpUserChange::Delete(name) => accounts.users.retain(|u| u.username != name),
            FtpUserChange::Limit(limit) => {
                if !USER_LIMITS.contains(&limit) {
                    return Err(Error::Invalid(format!(
                        "FTP 用户存储条数应为 {}-{}",
                        USER_LIMITS.start(),
                        USER_LIMITS.end()
                    )));
                }
                accounts.limit = limit;
            }
        }
        accounts.revision = revision.checked_add(1).ok_or(Error::StaleRevision)?;
        secrets.save_ftp(&accounts)?;
        Ok(accounts.public())
    }
}
