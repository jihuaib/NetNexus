//! Source names are virtual identifiers in SQLite, never host filesystem paths.
//! The empty scope is the active workspace. Project and upload namespaces are
//! disjoint, so clearing a workspace never removes a saved project.
use super::{compile, index::Index, progress::basename, Result};
use chrono::{SecondsFormat, Utc};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashSet, fs, path::Path};

const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_UPLOAD_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_SOURCE_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_FILE_COUNT: usize = 40_000;
const MAX_PATH_BYTES: usize = 1024;
const MAX_PROJECT_CHARS: usize = 80;
const MAX_UPLOAD_ID_BYTES: usize = 128;
const EXPIRED_UPLOAD_OFFSET: &str = "-1 hour";
const CACHE_VERSION: u32 = 1;
const MAX_CACHE_OBJECTS: usize = 250_000;
const MAX_CACHE_BYTES: usize = 256 * 1024 * 1024;
const PROJECTS: &str = "snmp-mib/projects";

pub fn open(path: &Path) -> Result<Connection> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    if path.is_symlink() {
        return Err("MIB 工作区不能使用符号链接".into());
    }
    // The instance root may have an OS alias (e.g. /tmp on macOS).
    // Resolve it before SQLite refuses symlinks below the private directory.
    #[cfg(unix)]
    let path = fs::canonicalize(path)?;
    let db = Connection::open_with_flags(
        path.join("registry.sqlite3"),
        OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|_| "无法打开 MIB 工作区")?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS sources(
        scope TEXT NOT NULL, path TEXT NOT NULL, content TEXT NOT NULL, bytes INTEGER NOT NULL,
        uploaded INTEGER NOT NULL DEFAULT (unixepoch()), UNIQUE(scope,path));
        CREATE INDEX IF NOT EXISTS upload_usage ON sources(scope,uploaded,bytes);
        CREATE TABLE IF NOT EXISTS registry(
        scope TEXT PRIMARY KEY, version INTEGER NOT NULL, requested TEXT NOT NULL, snapshot BLOB,
        project TEXT NOT NULL DEFAULT '', updated TEXT NOT NULL DEFAULT '');",
    )?;
    Ok(db)
}

pub fn restore(db: &Connection) -> Result<Option<Index>> {
    let bytes: Option<Vec<u8>> = db
        .query_row(
            "SELECT snapshot FROM registry WHERE scope='' AND version=?1 AND snapshot IS NOT NULL",
            [CACHE_VERSION],
            |row| row.get(0),
        )
        .optional()?;
    let Some(raw) = bytes else { return Ok(None) };
    let mut index: Index = serde_json::from_slice(&raw)?;
    index.cache_hit = true;
    index.rebuild();
    Ok(Some(index))
}

pub fn save(db: &Connection, index: &Index) -> Result<()> {
    let cache = if index.definitions.len() <= MAX_CACHE_OBJECTS {
        Some(serde_json::to_vec(index)?).filter(|b| b.len() <= MAX_CACHE_BYTES)
    } else {
        None
    };
    db.execute(
        "INSERT OR REPLACE INTO registry(scope,version,requested,snapshot) VALUES('',?1,?2,?3)",
        params![
            CACHE_VERSION,
            serde_json::to_string(&index.report.requested_files)?,
            cache
        ],
    )?;
    Ok(())
}

pub fn requested(db: &Connection) -> Result<Vec<String>> {
    let roots: Option<String> = db
        .query_row("SELECT requested FROM registry WHERE scope=''", [], |row| {
            row.get(0)
        })
        .optional()?;
    Ok(serde_json::from_str(roots.as_deref().unwrap_or("[]"))?)
}

fn valid(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PATH_BYTES
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.'))
}

fn source_path(path: &str) -> Result<()> {
    if !valid(path) {
        return Err("MIB 文件路径无效".into());
    }
    if let Some((_, ext)) = basename(path).rsplit_once('.') {
        if !matches!(ext.to_ascii_lowercase().as_str(), "mib" | "my" | "txt") {
            return Err("该文件不是支持的MIB源码类型".into());
        }
    }
    Ok(())
}

pub fn source(db: &Connection, data: &Value) -> Result<Value> {
    let path = data["filePath"].as_str().ok_or("缺少MIB文件路径")?;
    source_path(path)?;
    let content: String = db
        .query_row(
            "SELECT content FROM sources WHERE scope='' AND path=?1",
            [path],
            |r| r.get(0),
        )
        .optional()?
        .ok_or("当前MIB编译工作区中不存在该文件")?;
    if content.len() > MAX_FILE_BYTES {
        return Err("MIB源码文件超过16MB，无法在界面中预览".into());
    }
    Ok(json!({"filePath":path,"fileName":basename(path),"source":content}))
}

fn upload_scope(data: &Value) -> Result<String> {
    let id = data["uploadId"]
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && id.len() <= MAX_UPLOAD_ID_BYTES
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        })
        .ok_or("MIB 上传标识无效")?;
    Ok(format!("upload:{id}"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    #[serde(alias = "path")]
    file_path: String,
    source: String,
}

fn insert(db: &Connection, scope: &str, files: Value) -> Result<Vec<String>> {
    let sources: Vec<File> = serde_json::from_value(files).map_err(|_| "MIB 文件列表格式无效")?;
    let mut paths = Vec::new();
    let mut write = db.prepare(
        "INSERT INTO sources(scope,path,content,bytes) VALUES(?1,?2,?3,?4)
        ON CONFLICT(scope,path) DO UPDATE SET content=excluded.content,
        bytes=excluded.bytes,uploaded=unixepoch()",
    )?;
    for file in sources {
        source_path(&file.file_path)?;
        if file.source.len() > MAX_FILE_BYTES {
            return Err("单个 MIB 文件超过 16MB".into());
        }
        write.execute(params![
            scope,
            file.file_path,
            file.source,
            file.source.len()
        ])?;
        paths.push(file.file_path);
    }
    Ok(paths)
}

pub fn upload(db: &Connection, mut data: Value) -> Result<Value> {
    let scope = upload_scope(&data)?;
    db.execute(
        "DELETE FROM sources WHERE scope IN (SELECT scope FROM sources WHERE scope GLOB 'upload:*'
        GROUP BY scope HAVING max(uploaded) < unixepoch(?1))",
        [EXPIRED_UPLOAD_OFFSET],
    )?;
    let files = insert(db, &scope, data["files"].take())?;
    let (size, count): (u64, usize) = db.query_row(
        "SELECT coalesce(sum(bytes),0),count(*) FROM sources WHERE scope GLOB 'upload:*'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if size > MAX_UPLOAD_BYTES || count > MAX_FILE_COUNT {
        return Err("MIB 上传暂存区已满".into());
    }
    Ok(json!({"uploadId":data["uploadId"],"fileCount":files.len()}))
}

fn module(db: &Connection, scope: &str, path: &str) -> Result<Option<String>> {
    let mut read = db.prepare_cached("SELECT content FROM sources WHERE scope=?1 AND path=?2")?;
    Ok(read
        .query_row(params![scope, path], |row| {
            Ok(compile::module_name(path, row.get_ref(0)?.as_str()?))
        })
        .optional()?
        .flatten())
}

// A standalone browser File exposes only its basename. Keep the first path
// stable and assign a readable virtual directory to each distinct module.
fn separate_names(db: &Connection, scope: &str, roots: &mut [String]) -> Result<()> {
    for path in roots.iter_mut().filter(|p| !p.contains('/')) {
        let Some(active) = module(db, "", path)? else {
            continue;
        };
        let Some(incoming) = module(db, scope, path)? else {
            continue;
        };
        if active == incoming {
            continue;
        }
        let mut target = format!("{incoming}/{path}");
        let mut suffix = 2;
        while module(db, "", &target)?.is_some_and(|name| name != incoming) {
            target = format!("{incoming}-{suffix}/{path}");
            suffix += 1;
        }
        source_path(&target)?;
        db.execute(
            "UPDATE sources SET path=?3 WHERE scope=?1 AND path=?2",
            params![scope, path.as_str(), target],
        )?;
        *path = target;
    }
    Ok(())
}

pub fn apply(db: &Connection, data: &mut Value) -> Result<(Vec<String>, bool)> {
    let previous = requested(db)?;
    let append = data["mode"] == "append";
    let selected = data.get("requestedFiles").or_else(|| data.get("filePaths"));
    let omitted = selected.is_none();
    let mut roots: Vec<String> = selected
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| "MIB 导入列表无效")?
        .unwrap_or_default();
    // Stage inline sources in the same transaction as the workspace change.
    let scope = if data["uploadId"].is_null() {
        "inline".to_owned()
    } else {
        upload_scope(data)?
    };
    if data.get("files").is_some() {
        insert(db, &scope, data["files"].take())?;
    }
    let mut read = db.prepare("SELECT path FROM sources WHERE scope=?1 ORDER BY rowid")?;
    let added = read
        .query_map([&scope], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    if added.is_empty() && !data["uploadId"].is_null() {
        return Err("未找到待编译的 MIB 上传批次".into());
    }
    if append {
        if roots.is_empty() {
            roots.clone_from(&added);
        }
        let mut current = previous.clone();
        let directories: Vec<String> = data
            .get("replaceDirectories")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| "MIB 替换目录列表无效")?
            .unwrap_or_default();
        for directory in directories {
            let prefix = format!("{directory}/");
            if !roots.contains(&directory) || !added.iter().any(|p| p.starts_with(&prefix)) {
                return Err("缺少待替换目录的 MIB 上传内容".into());
            }
            db.execute(
                "DELETE FROM sources WHERE scope='' AND substr(path,1,length(?1))=?1",
                [&prefix],
            )?;
            current.retain(|p| !p.starts_with(&prefix));
        }
        separate_names(db, &scope, &mut roots)?;
        current.append(&mut roots);
        roots = current;
    } else if omitted || (roots.is_empty() && !added.is_empty()) {
        roots = previous.clone();
        roots.extend(added.iter().cloned());
    }
    if !added.is_empty() {
        db.execute(
            "INSERT INTO sources(scope,path,content,bytes)
            SELECT '',path,content,bytes FROM sources WHERE scope=?1 ORDER BY rowid
            ON CONFLICT(scope,path) DO UPDATE SET content=excluded.content, bytes=excluded.bytes",
            [&scope],
        )?;
        db.execute("DELETE FROM sources WHERE scope=?1", [&scope])?;
    }
    let mut seen = HashSet::new();
    roots.retain(|s| seen.insert(s.clone()));
    if roots.iter().any(|p| !valid(p)) {
        return Err("MIB 导入路径无效".into());
    }
    let mut files = db.prepare("SELECT path FROM sources WHERE scope=''")?;
    let paths = files
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    let mut found = HashSet::new();
    let mut delete = db.prepare("DELETE FROM sources WHERE scope='' AND path=?1")?;
    for path in paths {
        let mut keep = false;
        for prefix in
            std::iter::successors(Some(path.as_str()), |key| key.rsplit_once('/').map(|x| x.0))
        {
            if seen.contains(prefix) {
                found.insert(prefix.to_owned());
                keep = true;
            }
        }
        if !keep {
            delete.execute([&path])?;
        }
    }
    if found.len() != roots.len() {
        return Err("当前MIB编译工作区中不存在该文件".into());
    }
    let (size, count): (u64, usize) = db.query_row(
        "SELECT coalesce(sum(bytes),0),count(*) FROM sources WHERE scope=''",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if size > MAX_SOURCE_BYTES || count > MAX_FILE_COUNT {
        return Err("MIB 文件总量超过工作区上限".into());
    }
    let changed = !added.is_empty() || previous != roots;
    Ok((roots, changed))
}

pub fn clear(db: &Connection) -> Result<()> {
    db.execute(
        "DELETE FROM sources WHERE scope='' OR scope GLOB 'upload:*'",
        [],
    )?;
    db.execute("DELETE FROM registry WHERE scope=''", [])?;
    Ok(())
}

fn project_name(data: &Value) -> Result<String> {
    let raw = data["name"]
        .as_str()
        .or_else(|| data["projectName"].as_str())
        .unwrap_or_default();
    let name = raw
        .trim()
        .trim_start_matches('.')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("_")
        .replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_")
        .chars()
        .take(MAX_PROJECT_CHARS)
        .collect::<String>();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err("MIB 工程名无效".into());
    }
    Ok(name)
}

fn copy_sources(db: &Connection, from: &str, to: &str) -> Result<usize> {
    Ok(db.execute(
        "INSERT INTO sources(scope,path,content,bytes)
        SELECT ?1,path,content,bytes FROM sources WHERE scope=?2 ORDER BY rowid",
        params![to, from],
    )?)
}

pub fn save_project(db: &Connection, data: &Value, index: &Index) -> Result<Value> {
    let name = project_name(data)?;
    let scope = format!("project:{name}");
    if db
        .prepare("SELECT 1 FROM registry WHERE scope=?1")?
        .exists([&scope])?
    {
        return Err("工程名已存在，请换一个名称".into());
    }
    let count = copy_sources(db, "", &scope)?;
    if count == 0 {
        return Err("请先导入并编译MIB文件".into());
    }
    let time = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let project = json!({"name":name,"projectName":name,"directory":format!("{PROJECTS}/{name}"),
        "createdAt":time,"updatedAt":time,"fileCount":count,"moduleCount":index.report.modules.len(),
        "modules":index.report.modules,"totalObjects":index.definitions.len()});
    db.execute(
        "INSERT INTO registry(scope,version,requested,snapshot,project,updated)
        SELECT ?1,version,requested,snapshot,?2,?3 FROM registry WHERE scope=''",
        params![scope, project.to_string(), time],
    )?;
    Ok(json!({"project":project,"summary":index.summary()}))
}

pub fn projects(db: &Connection) -> Result<Value> {
    let mut query = db.prepare(
        "SELECT project FROM registry WHERE scope LIKE 'project:%' ORDER BY updated DESC",
    )?;
    let mut projects = Vec::new();
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        projects.push(serde_json::from_str::<Value>(row.get_ref(0)?.as_str()?)?);
    }
    Ok(json!({"rootDir":PROJECTS,"projects":projects}))
}

pub fn import(db: &Connection, data: &Value) -> Result<Value> {
    let scope = format!("project:{}", project_name(data)?);
    let text: String = db
        .query_row(
            "SELECT project FROM registry WHERE scope=?1",
            [&scope],
            |r| r.get(0),
        )
        .optional()?
        .ok_or("MIB 工程不存在")?;
    db.execute("DELETE FROM sources WHERE scope=''", [])?;
    if copy_sources(db, &scope, "")? == 0 {
        return Err("工程内没有可用的MIB源文件".into());
    }
    db.execute(
        "INSERT OR REPLACE INTO registry(scope,version,requested,snapshot)
        SELECT '',version,requested,snapshot FROM registry WHERE scope=?1",
        [&scope],
    )?;
    Ok(serde_json::from_str(&text)?)
}
