//! Both protocols operate on directory handles. Client paths are never joined
//! to a host path, even for a new file whose final component does not yet exist.
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
#[cfg(unix)]
use cap_std::fs::OpenOptionsExt;
use cap_std::fs::{Dir, OpenOptions};
use std::{
    io::{self, ErrorKind},
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};
use tokio::{fs::File, io::AsyncWriteExt, task::spawn_blocking};
use uuid::Uuid;

const STAGING: &str = ".netnexus-upload-";
const LIST_LIMIT: usize = 10_000;
#[cfg(unix)]
const PRIVATE_UPLOAD_MODE: u32 = 0o600;

#[derive(Clone)]
pub struct Root(Arc<Dir>);

pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: SystemTime,
}

fn denied() -> io::Error {
    ErrorKind::PermissionDenied.into()
}

fn allowed(name: &str) -> bool {
    !name.contains(['\\', ':'])
        && !name.chars().any(char::is_control)
        && !name.to_ascii_lowercase().starts_with(STAGING)
}

fn relative(path: &str) -> io::Result<PathBuf> {
    let path = Path::new(path.trim_start_matches('/'));
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => continue,
            Component::Normal(s) if s.to_str().is_some_and(allowed) => result.push(s),
            _ => return Err(denied()),
        }
    }
    Ok(result)
}

fn directory(root: &Dir, path: &Path) -> io::Result<Dir> {
    let mut dir = root.try_clone()?;
    for part in path {
        dir = dir.open_dir_nofollow(part)?;
    }
    Ok(dir)
}

impl Root {
    pub async fn open(root_dir: &str) -> io::Result<Self> {
        let path = PathBuf::from(root_dir);
        spawn_blocking(move || {
            let dir = Dir::open_ambient_dir(path, cap_std::ambient_authority())?;
            Ok(Self(Arc::new(dir)))
        })
        .await?
    }

    /// The service authorizes canonical paths. Re-open each component without
    /// following links, including if a directory was replaced since selection.
    pub async fn open_canonical(path: PathBuf) -> io::Result<Self> {
        spawn_blocking(move || {
            if !path.is_absolute() {
                return Err(denied());
            }
            let base = path.ancestors().last().ok_or_else(denied)?;
            let dir = Dir::open_ambient_dir(base, cap_std::ambient_authority())?;
            let parts = path.strip_prefix(base).map_err(|_| denied())?;
            if !parts
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
            {
                return Err(denied());
            }
            Ok(Self(Arc::new(directory(&dir, parts)?)))
        })
        .await?
    }

    async fn with_parent<T: Send + 'static>(
        &self,
        path: &str,
        action: impl FnOnce(Dir, &Path) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let root = self.0.clone();
        let path = relative(path)?;
        spawn_blocking(move || {
            let parent = directory(&root, path.parent().ok_or_else(denied)?)?;
            action(parent, Path::new(path.file_name().ok_or_else(denied)?))
        })
        .await?
    }

    pub async fn read(&self, path: &str) -> io::Result<File> {
        self.with_parent(path, |dir, name| {
            if !dir.symlink_metadata(name)?.is_file() {
                return Err(denied());
            }
            let mut opts = OpenOptions::new();
            opts.read(true).follow(FollowSymlinks::No);
            #[cfg(unix)]
            opts.custom_flags(libc::O_NONBLOCK);
            let file = dir.open_with(name, &opts)?;
            if !file.metadata()?.is_file() {
                return Err(denied());
            }
            Ok(File::from_std(file.into_std()))
        })
        .await
    }

    pub async fn upload(&self, path: &str) -> io::Result<Upload> {
        self.with_parent(path, |dir, name| {
            match dir.symlink_metadata(name) {
                Ok(meta) if !meta.is_file() => return Err(denied()),
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
                _ => (),
            }
            let temp = format!("{STAGING}{}", Uuid::new_v4());
            let mut opts = OpenOptions::new();
            opts.create_new(true).write(true);
            #[cfg(unix)]
            opts.mode(PRIVATE_UPLOAD_MODE);
            let file = dir.open_with(&temp, &opts)?;
            Ok(Upload {
                file: File::from_std(file.into_std()),
                target: Pending {
                    dir,
                    temp,
                    name: name.to_owned(),
                },
            })
        })
        .await
    }

    pub async fn list(&self, path: &str) -> io::Result<Vec<Entry>> {
        let root = self.0.clone();
        let path = relative(path)?;
        spawn_blocking(move || {
            let dir = directory(&root, &path)?;
            let mut entries = vec![];
            for item in dir.entries()? {
                let item = item?;
                let Ok(name) = item.file_name().into_string() else {
                    continue;
                };
                if !allowed(&name) {
                    continue;
                }
                let Ok(meta) = dir.symlink_metadata(&name) else {
                    continue;
                };
                if !meta.is_dir() && !meta.is_file() {
                    continue;
                }
                if entries.len() == LIST_LIMIT {
                    return Err(io::Error::other("目录条目过多"));
                }
                entries.push(Entry {
                    name,
                    is_dir: meta.is_dir(),
                    size: meta.len(),
                    modified: meta.modified()?.into_std(),
                });
            }
            Ok(entries)
        })
        .await?
    }

    pub async fn is_dir(&self, path: &str) -> io::Result<bool> {
        let root = self.0.clone();
        let path = relative(path)?;
        spawn_blocking(move || directory(&root, &path).map(|_| true)).await?
    }

    pub async fn create_dir(&self, path: &str) -> io::Result<()> {
        self.with_parent(path, |dir, name| dir.create_dir(name))
            .await
    }

    pub async fn remove_dir(&self, path: &str) -> io::Result<()> {
        self.with_parent(path, |dir, name| dir.remove_dir(name))
            .await
    }

    pub async fn remove_file(&self, path: &str) -> io::Result<()> {
        self.with_parent(path, |dir, name| dir.remove_file(name))
            .await
    }
}

/// An aborted transfer must leave the previous file intact.
pub struct Upload {
    pub file: File,
    target: Pending,
}

struct Pending {
    dir: Dir,
    temp: String,
    name: PathBuf,
}

impl Upload {
    pub async fn commit(mut self) -> io::Result<()> {
        self.file.flush().await?;
        drop(self.file);
        let mut target = self.target;
        spawn_blocking(move || {
            target.dir.rename(&target.temp, &target.dir, &target.name)?;
            target.temp.clear();
            Ok(())
        })
        .await?
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.temp.is_empty() {
            let _ = self.dir.remove_file(&self.temp);
        }
    }
}
