//! One file per stable source. Only discovery, publication and deletion
//! require coordination. SQLite transactions on live sources are independent.
use crate::{
    files::{self, valid, CLIENTS, COUNTER, SUFFIXES},
    refresh,
};
use anyhow::{anyhow, ensure, Context, Result};
use rusqlite::{params, Connection, OpenFlags};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, RwLock},
};

const RANGE: i64 = 1 << 40;

/// Open a read transaction for only the source currently being visited.
/// Even a long history of disconnected clients uses bounded file handles.
pub(crate) struct SourceFile {
    pub src: String,
    path: PathBuf,
}

impl SourceFile {
    pub fn snapshot(&self) -> Result<Connection> {
        let db = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.execute_batch("BEGIN; SELECT singleton FROM identity;")?;
        Ok(db)
    }
}

#[derive(Default)]
struct Index {
    files: BTreeMap<String, i64>,
    next: i64,
}

pub(crate) struct Catalog {
    directory: PathBuf,
    index: Mutex<Index>,
    // Removing a source must wait for snapshots even on platforms where
    // unlinking an open SQLite file is allowed. Readers never fence appends.
    readers: RwLock<()>,
}

fn writer(path: &Path, create: bool) -> Result<Connection> {
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE;
    if create {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let db = Connection::open_with_flags(path, flags)?;
    db.set_prepared_statement_cache_capacity(48);
    db.execute_batch(
        "PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL; PRAGMA wal_autocheckpoint=2000;",
    )?;
    Ok(db)
}

fn recover(db: &Connection, src: &str) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    // An online flag at startup can only belong to an interrupted session.
    if tx.execute("UPDATE clients SET online=0,data=json_set(data,'$.isOnline',json('false'),'$.connectionState','closed') WHERE src=? AND online=1",[src])?!=0 {
        tx.execute("UPDATE epochs SET started=NULL,state='down',reason='collector-restart'",[])?;
        refresh::mark_stale(&tx,src,None,"collector-restart")?;
        tx.execute("UPDATE owners SET data=json_set(data,'$.isOnline',json('false')) WHERE src=?",[src])?;
    }
    tx.commit()?;
    Ok(())
}

impl Catalog {
    pub fn discover(root: &Path) -> Result<Self> {
        let directory = root.join(CLIENTS);
        let mut index = Index::default();
        if directory.try_exists()? {
            ensure!(
                directory.symlink_metadata()?.file_type().is_dir(),
                "无效的 BMP 数据目录"
            );
            let counter = directory.join(COUNTER);
            if counter.try_exists()? {
                index.next = fs::read_to_string(counter)?.trim().parse()?;
                ensure!(
                    (0..=i64::MAX / RANGE).contains(&index.next),
                    "BMP 数据库编号无效"
                );
            }
            let mut used = std::collections::HashSet::new();
            for entry in fs::read_dir(&directory)? {
                let entry = entry?;
                let name = entry.file_name();
                let Some(src) = name
                    .to_str()
                    .and_then(|s| s.strip_suffix(".sqlite3"))
                    .filter(|s| valid(s))
                else {
                    continue;
                };
                ensure!(entry.file_type()?.is_file(), "无效的 BMP 数据文件");
                let db = writer(&entry.path(), false)?;
                let ordinal: i64 = db.query_row(
                    "SELECT ordinal FROM identity WHERE singleton=1 AND src=?",
                    [src],
                    |r| r.get(0),
                )?;
                ensure!(
                    (0..i64::MAX / RANGE).contains(&ordinal) && used.insert(ordinal),
                    "BMP 数据库编号无效或重复"
                );
                recover(&db, src)?;
                index.files.insert(src.to_owned(), ordinal);
                index.next = index.next.max(ordinal + 1);
            }
        }
        Ok(Self {
            directory,
            index: Mutex::new(index),
            readers: RwLock::new(()),
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Index>> {
        self.index.lock().map_err(|_| anyhow!("BMP 目录索引不可用"))
    }

    pub fn count(&self) -> Result<usize> {
        Ok(self.lock()?.files.len())
    }

    fn path(&self, src: &str) -> PathBuf {
        self.directory.join(format!("{src}.sqlite3"))
    }

    pub fn open(&self, src: &str, create: bool) -> Result<Connection> {
        ensure!(valid(src), "无效的 BMP 源标识");
        let mut index = self.lock()?;
        let path = self.path(src);
        if index.files.contains_key(src) {
            drop(index);
            return writer(&path, false);
        }
        ensure!(create, "找不到 BMP 客户端");
        let ordinal = index.next;
        ensure!(ordinal < i64::MAX / RANGE, "BMP 数据库编号已耗尽");
        fs::create_dir_all(&self.directory)?;
        ensure!(
            self.directory.symlink_metadata()?.file_type().is_dir(),
            "无效的 BMP 数据目录"
        );
        // Publish only a fully initialized database. A crash before the rename
        // cannot expose a partial schema or reuse a different source's file.
        let tmp = path.with_extension("initializing");
        if tmp.try_exists()? {
            fs::remove_file(&tmp)?;
        }
        let db = writer(&tmp, true)?;
        let base = ordinal * RANGE;
        let schema = include_str!("schema.sql")
            .replace("__FIRST__", &(base + 1).to_string())
            .replace("__LAST__", &(base + RANGE).to_string());
        db.execute_batch(&schema)?;
        db.execute("INSERT INTO identity VALUES(1,?,?)", params![src, ordinal])?;
        db.execute(
            "INSERT INTO sqlite_sequence(name,seq) VALUES('routes',?)",
            [base],
        )?;
        db.close().map_err(|(_, err)| err)?;
        ensure!(!path.try_exists()?, "BMP 源数据库已存在");
        // Persist the high-water mark before publication. Even after deleting
        // the last source and restarting, an old route ID cannot alias a new source.
        let counter = self.directory.join("next-ordinal.tmp");
        fs::write(&counter, (ordinal + 1).to_string())?;
        fs::rename(counter, self.directory.join(COUNTER))?;
        fs::rename(tmp, &path)?;
        index.files.insert(src.to_owned(), ordinal);
        index.next += 1;
        drop(index);
        writer(&path, false)
    }

    pub fn snapshots<T>(
        &self,
        source: Option<&str>,
        read: impl FnOnce(&[SourceFile]) -> Result<T>,
    ) -> Result<T> {
        let _lease = self.readers.read().map_err(|_| anyhow!("BMP 读取不可用"))?;
        let mut paths: Vec<_> = self
            .lock()?
            .files
            .iter()
            .filter(|(src, _)| source.is_none_or(|id| id == src.as_str()))
            .map(|(src, n)| {
                (
                    *n,
                    SourceFile {
                        src: src.clone(),
                        path: self.path(src),
                    },
                )
            })
            .collect();
        paths.sort_unstable_by_key(|(ordinal, _)| *ordinal);
        let readers = paths
            .into_iter()
            .map(|(_, source)| source)
            .collect::<Vec<_>>();
        read(&readers)
    }

    pub fn info(&self, running: bool) -> Result<Value> {
        let index = self.lock()?;
        let mut size = 0;
        let mut count = 0;
        for src in index.files.keys() {
            for suffix in SUFFIXES {
                let path = self.directory.join(format!("{src}.sqlite3{suffix}"));
                match path.metadata() {
                    Ok(meta) => {
                        size += meta.len();
                        count += 1;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(files::info(
            &self.directory,
            running,
            index.files.len(),
            count,
            size,
        ))
    }

    pub fn remove(&self, target: Option<(&str, &str)>) -> Result<Value> {
        let _lease = self
            .readers
            .write()
            .map_err(|_| anyhow!("BMP 读取不可用"))?;
        let mut index = self.lock()?;
        let sources = if let Some((src, remote)) = target {
            ensure!(index.files.contains_key(src), "找不到 BMP 客户端");
            let db = writer(&self.path(src), false)?;
            let offline:bool=db.query_row("SELECT online=0 AND json_extract(data,'$.remoteIp')=? FROM clients WHERE src=?",params![remote,src],|r|r.get(0)).context("找不到 BMP 客户端")?;
            ensure!(offline, "客户端在线或标识不匹配");
            vec![src.to_owned()]
        } else {
            index.files.keys().cloned().collect()
        };
        let mut deleted = 0;
        for src in sources {
            for suffix in SUFFIXES {
                let path = self.directory.join(format!("{src}.sqlite3{suffix}"));
                if path.try_exists()? {
                    fs::remove_file(path)?;
                    deleted += 1;
                }
            }
            index.files.remove(&src);
        }
        if target.is_none() {
            let counter = self.directory.join(COUNTER);
            if counter.try_exists()? {
                fs::remove_file(counter)?;
            }
            index.next = 0;
        }
        Ok(if let Some((src, _)) = target {
            json!({"deleted":1,"sourceId":src})
        } else {
            json!({"deleted":deleted})
        })
    }
}
