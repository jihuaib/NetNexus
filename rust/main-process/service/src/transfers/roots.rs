//! A browser can only choose a subdirectory of the operator's configured share.
//! Desktop selections come from the native folder dialog, never an HTTP path grant.
use crate::Error;
use anyhow::{ensure, Context, Result};
use netnexus_transfer_fs::Root;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

pub enum TransferAccess {
    Desktop,
    Server { directory: Option<PathBuf> },
}

pub(super) struct Roots {
    instance: PathBuf,
    server: Option<PathBuf>,
    selected: Mutex<HashSet<PathBuf>>,
}

impl Roots {
    pub fn new(directory: &Path, access: TransferAccess) -> Result<Self> {
        let instance = directory.canonicalize()?;
        let server = match access {
            TransferAccess::Desktop => None,
            TransferAccess::Server { directory } => {
                let default = instance.join("transfers");
                let path = match directory {
                    Some(path) => path.canonicalize().context("共享目录不存在")?,
                    None => {
                        fs::create_dir_all(&default)?;
                        ensure!(
                            default.symlink_metadata()?.is_dir(),
                            "共享目录不能是符号链接"
                        );
                        default.clone()
                    }
                };
                ensure!(path.is_dir() && path.to_str().is_some(), "共享目录无效");
                ensure!(
                    !instance.starts_with(&path)
                        && (!path.starts_with(&instance) || path.starts_with(&default)),
                    "共享目录不能包含实例数据"
                );
                Some(path)
            }
        };
        Ok(Self {
            instance,
            server,
            selected: Mutex::default(),
        })
    }

    pub fn server(&self) -> Option<&Path> {
        self.server.as_deref()
    }

    pub fn select(&self, path: PathBuf) -> Result<PathBuf> {
        let path = path.canonicalize().context("无法访问所选目录")?;
        ensure!(
            self.server.is_none() && path.is_dir() && path.to_str().is_some(),
            "请选择本机目录"
        );
        ensure!(
            !self.instance.starts_with(&path) && !path.starts_with(&self.instance),
            "请选择与应用数据分开的共享目录"
        );
        self.selected.lock().unwrap().insert(path.clone());
        Ok(path)
    }

    pub async fn open(&self, root: &str, previously_saved: bool) -> Result<Root, Error> {
        let path = Path::new(root);
        let authorized = match &self.server {
            Some(base) => path.starts_with(base),
            None => previously_saved || self.selected.lock().unwrap().contains(path),
        };
        if !authorized {
            return Err(Error::Invalid("请在已授权的共享目录内选择根目录".into()));
        }
        Root::open_canonical(path.to_owned())
            .await
            .map_err(|_| Error::Invalid("根目录不存在、含符号链接或无法访问".into()))
    }
}
