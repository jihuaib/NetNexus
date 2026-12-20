//! File management never opens SQLite or creates a BGP directory.
use crate::{BgpSettings, RIB_FILE};
use anyhow::{ensure, Context as _, Result};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use serde_json::{json, Value};
use std::{fs::File, io, path::Path};

/// Called by the host with the speaker stopped and lifecycle changes excluded.
pub fn database_files(root: &Path, delete: bool) -> Result<Value> {
    let directory = open_directory(root)?;
    let _lock = match &directory {
        Some(dir) if delete => lock_existing(dir)?,
        _ => None,
    };
    manage(directory.as_ref(), false, delete)
}

pub(super) fn for_service(settings: &BgpSettings, running: bool, delete: bool) -> Result<Value> {
    ensure!(!delete || !running, "删除数据库前请先停止 BGP");
    // The service already owns the store lock.
    let root = settings
        .directory()
        .parent()
        .context("无效的 BGP 数据目录")?;
    manage(open_directory(root)?.as_ref(), running, delete)
}

fn open_directory(root: &Path) -> Result<Option<Dir>> {
    let root = std::path::absolute(root)?;
    let open = || -> io::Result<Dir> {
        let instance = match (root.parent(), root.file_name()) {
            (Some(parent), Some(name)) => {
                Dir::open_ambient_dir(parent, cap_std::ambient_authority())?
                    .open_dir_nofollow(name)?
            }
            _ => Dir::open_ambient_dir(&root, cap_std::ambient_authority())?,
        };
        instance.open_dir_nofollow("bgp")
    };
    match open() {
        Ok(dir) => Ok(Some(dir)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).context("无效的 BGP 数据目录"),
    }
}

fn lock_existing(dir: &Dir) -> Result<Option<File>> {
    match dir.symlink_metadata("instance.lock") {
        Ok(meta) => ensure!(meta.is_file(), "无效的 BGP 锁文件"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).follow(FollowSymlinks::No);
    let lock = dir.open_with("instance.lock", &options)?.into_std();
    lock.try_lock().context("BGP 数据目录已被占用或无法锁定")?;
    Ok(Some(lock))
}

fn manage(directory: Option<&Dir>, running: bool, delete: bool) -> Result<Value> {
    let mut total = 0;
    let mut artifacts = vec![];
    if let Some(dir) = directory {
        // Check every member before deleting any part of the current database.
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let name = format!("{RIB_FILE}{suffix}");
            let meta = match dir.symlink_metadata(&name) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            ensure!(meta.is_file(), "拒绝访问非普通 BGP 数据库文件");
            total += meta.len();
            artifacts.push(name);
        }
        if delete {
            for name in &artifacts {
                dir.remove_file(name)?;
            }
        }
    }
    if delete {
        let mut result = manage(directory, false, false)?;
        result["deleted"] = json!(!artifacts.is_empty());
        result["deletedFileCount"] = json!(artifacts.len());
        result["reclaimedBytes"] = json!(total);
        tracing::info!(
            files = artifacts.len(),
            bytes = total,
            "BGP 路由数据库清理完成"
        );
        return Ok(result);
    }
    Ok(json!({
        "dbPath": format!("bgp/{RIB_FILE}"),
        "exists": !artifacts.is_empty(),
        "running": running,
        "starting": false,
        "stopping": false,
        "deleting": false,
        "exporting": false,
        "busy": running,
        "totalSize": total,
        "fileCount": artifacts.len(),
        "canDelete": !running && !artifacts.is_empty()
    }))
}
