//! File management while the collector is stopped. No SQLite connection or recovery.
use anyhow::{ensure, Context, Result};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use serde_json::{json, Value};
use std::{io, path::Path};

pub(crate) const CLIENTS: &str = "routes-v3.clients";
pub(crate) const COUNTER: &str = "next-ordinal";
pub(crate) const SUFFIXES: [&str; 4] = ["-shm", "-wal", "-journal", ""];

const SOURCE_ID_HEX_LEN: usize = 64; // Hexadecimal SHA-256 digest

pub(crate) fn valid(src: &str) -> bool {
    src.len() == SOURCE_ID_HEX_LEN
        && src
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn info(
    directory: &Path,
    running: bool,
    clients: usize,
    count: usize,
    size: u64,
) -> Value {
    json!({"running":running,"busy":running,"starting":false,"deleting":false,
        "exists":count>0,"fileCount":count,"totalSize":size,"storageDirectory":directory,
        "dbPath":directory,"clientDatabaseCount":clients})
}

fn client_directory(root: &Path) -> io::Result<Dir> {
    // Pin the instance and each subdirectory before inspecting or unlinking
    // files. A replaced path cannot redirect the operation to another directory.
    let root = std::path::absolute(root)?;
    let authority = cap_std::ambient_authority();
    let instance = match (root.parent(), root.file_name()) {
        (Some(parent), Some(name)) => {
            Dir::open_ambient_dir(parent, authority)?.open_dir_nofollow(name)?
        }
        _ => Dir::open_ambient_dir(root, authority)?,
    };
    instance
        .open_dir_nofollow("bmp")?
        .open_dir_nofollow(CLIENTS)
}

/// The caller must exclude collector startup until this operation completes.
pub fn database_files(root: &Path, delete: bool) -> Result<Value> {
    manage_files(root, delete).inspect_err(|error| {
        tracing::error!(delete, reason = %crate::failure_reason(error), "BMP 离线数据库文件操作失败");
    })
}

fn manage_files(root: &Path, delete: bool) -> Result<Value> {
    let directory = root.join("bmp").join(CLIENTS);
    let dir = match client_directory(root) {
        Ok(dir) => dir,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(if delete {
                json!({"deleted":0})
            } else {
                info(&directory, false, 0, 0, 0)
            });
        }
        Err(err) => return Err(err.into()),
    };

    // Validate every target before the first removal. Only the exact source
    // names and SQLite companion files belong to this format.
    let mut files = Vec::new();
    let mut clients = 0;
    let mut size = 0u64;
    let mut counter = false;
    for entry in dir.entries()? {
        let Ok(name) = entry?.file_name().into_string() else {
            continue;
        };
        if name == COUNTER {
            ensure!(
                dir.symlink_metadata(&name)?.is_file(),
                "无效的 BMP 数据库编号文件"
            );
            counter = true;
            continue;
        }
        let Some((src, suffix)) = name.split_once(".sqlite3") else {
            continue;
        };
        if !valid(src) || !SUFFIXES.contains(&suffix) {
            continue;
        }
        let metadata = dir.symlink_metadata(&name)?;
        ensure!(metadata.is_file(), "无效的 BMP 数据文件");
        size = size
            .checked_add(metadata.len())
            .context("BMP 数据库大小超出范围")?;
        clients += usize::from(suffix.is_empty());
        files.push(name);
    }
    if !delete {
        return Ok(info(&directory, false, clients, files.len(), size));
    }
    // Keep the ordinal high-water mark until all source files are gone.
    files.sort_unstable_by_key(|name| name.ends_with(".sqlite3"));
    for name in &files {
        dir.remove_file(name)?;
    }
    if counter {
        dir.remove_file(COUNTER)?;
    }
    tracing::info!(
        clients,
        files = files.len(),
        bytes = size,
        "BMP 离线数据库文件已删除"
    );
    Ok(json!({"deleted":files.len()}))
}
