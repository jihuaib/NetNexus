//! The browser supplies virtual paths and contents. Only the worker reads the
//! private descriptor cache. A failed compile leaves the last good unit intact.
mod projects;
pub use projects::export_directory;

use crate::registry::Registry;
use anyhow::{anyhow, bail, ensure, Context, Result};
use netnexus_contracts::grpc::UPLOAD_BYTES;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_SOURCE_BYTES: usize = 16 * 1024 * 1024;
const MAX_FILES: usize = 10000;
const MAX_PATH_BYTES: usize = 4096;
const ACTIVE: &str = "workspace.json";
const CACHE: &str = "descriptors.bin";
const CACHE_VERSION: &[u8] = b"netnexus-grpc-v1";
const SHA256_BYTES: usize = 32;
type Files = BTreeMap<String, String>;

#[derive(Default, Serialize, Deserialize, PartialEq, Clone)]
#[serde(rename_all = "camelCase")]
struct Sources {
    file_paths: Vec<String>,
    include_dirs: Vec<String>,
    files: Files,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    revision: u64,
    #[serde(flatten)]
    sources: Sources,
}

pub struct Workspace {
    root: PathBuf,
    saved: Saved,
    pub registry: Option<Arc<Registry>>,
    cache_hit: bool,
    restore_error: Option<String>,
}

fn write(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().context("无效工作区路径")?;
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => Ok(result?),
    }
}

fn virtual_path(path: &str) -> Result<String> {
    let path = path.replace('\\', "/");
    ensure!(
        path.len() <= MAX_PATH_BYTES
            && !path.chars().any(char::is_control)
            && !path.contains(':')
            && path
                .split('/')
                .all(|part| !matches!(part, "" | "." | "..") && !part.trim().is_empty()),
        "无效的工程相对路径"
    );
    Ok(path)
}

fn paths(input: &Value, directory: bool) -> Result<Vec<String>> {
    let mut unique = HashSet::new();
    let mut out = Vec::new();
    for value in input.as_array().into_iter().flatten() {
        let name = value.as_str().context("无效的 proto 路径")?;
        if name.is_empty() || (directory && name == ".") {
            continue;
        }
        let path = virtual_path(name)?;
        if unique.insert(path.clone()) {
            out.push(path)
        }
    }
    ensure!(out.len() <= MAX_FILES, "proto 路径过多");
    Ok(out)
}

fn uploads(input: Value) -> Result<Files> {
    if input.is_null() {
        return Ok(Files::new());
    }
    let Value::Object(items) = input else {
        bail!("请选择要上传的 proto 文件")
    };
    ensure!(items.len() <= MAX_FILES, "proto 文件过多");
    let mut files = Files::new();
    for (path, value) in items {
        let path = virtual_path(&path)?;
        ensure!(
            path.to_ascii_lowercase().ends_with(".proto"),
            "仅支持 .proto 源文件"
        );
        let Value::String(source) = value else {
            bail!("proto 文件内容无效")
        };
        ensure!(
            source.len() <= MAX_SOURCE_BYTES && !source.contains('\0'),
            "proto 文件内容无效或超过 16 MiB"
        );
        ensure!(
            files.insert(path, source).is_none(),
            "重复的 proto 文件路径"
        );
    }
    Ok(files)
}

// A directory selection is a complete snapshot. Ordinary file uploads and older clients
// still patch individual sources. These names are virtual roots, never host paths.
fn replacement_roots(input: Option<&Value>) -> Result<HashSet<&str>> {
    let Some(input) = input else {
        return Ok(HashSet::new());
    };
    let names = input.as_array().context("无效的 proto 目录列表")?;
    ensure!(names.len() <= MAX_FILES, "proto 目录过多");
    names
        .iter()
        .map(|name| {
            let root = name.as_str().context("无效的 proto 目录")?;
            ensure!(!virtual_path(root)?.contains('/'), "请选择顶层 proto 目录");
            Ok(root)
        })
        .collect()
}

impl Sources {
    fn fingerprint(&self) -> Result<[u8; SHA256_BYTES]> {
        let mut digest = Sha256::new();
        digest.update(CACHE_VERSION);
        serde_json::to_writer(&mut digest, self)?;
        Ok(digest.finalize().into())
    }

    fn restore(&self, path: &Path) -> Option<Registry> {
        let bytes = fs::read(path).ok()?;
        let (fingerprint, bin) = bytes.split_at_checked(SHA256_BYTES)?;
        if fingerprint != self.fingerprint().ok()? {
            return None;
        }
        let (hash, payload) = bin.split_at_checked(SHA256_BYTES)?;
        if hash != &Sha256::digest(payload)[..] {
            return None;
        }
        Registry::restore(payload).ok()
    }

    fn cache(&self, path: &Path, registry: &Registry) -> Result<()> {
        let snapshot = registry.snapshot();
        let mut bytes = self.fingerprint()?.to_vec();
        bytes.extend_from_slice(&Sha256::digest(&snapshot));
        bytes.extend_from_slice(&snapshot);
        write(path, &bytes)
    }

    fn build(&self) -> Result<Registry> {
        ensure!(
            self.files.len() <= MAX_FILES
                && self
                    .files
                    .iter()
                    .map(|(n, s)| n.len() + s.len())
                    .sum::<usize>()
                    <= UPLOAD_BYTES,
            "proto 工作区超过限制"
        );
        for path in &self.file_paths {
            if !self.files.contains_key(path) {
                return Err(anyhow!("缺少已选文件 {path}，请重新选择源文件"));
            }
        }
        Registry::compile(&self.files, &self.file_paths, &self.include_dirs)
    }
}

impl Workspace {
    fn read(directory: &Path) -> Result<Self> {
        let root = directory.join("grpc");
        let saved = match fs::read(root.join(ACTIVE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("无法读取 gRPC 工作区")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Saved::default(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            root,
            saved,
            registry: None,
            cache_hit: false,
            restore_error: None,
        })
    }

    pub fn open(directory: &Path) -> Result<Self> {
        let mut workspace = Self::read(directory)?;
        let sources = &workspace.saved.sources;
        if !sources.file_paths.is_empty() {
            let cache = workspace.root.join(CACHE);
            if let Some(registry) = sources.restore(&cache) {
                workspace.registry = Some(Arc::new(registry));
                workspace.cache_hit = true;
            } else {
                match sources.build() {
                    Ok(registry) => {
                        let _ = sources.cache(&cache, &registry);
                        workspace.registry = Some(Arc::new(registry));
                    }
                    Err(error) => workspace.restore_error = Some(error.to_string()),
                }
            }
        }
        Ok(workspace)
    }

    pub fn stopped(directory: &Path, op: &str, input: Value) -> Result<Value> {
        let mut workspace = Self::read(directory)?;
        if op == "clearProtos" {
            workspace.change(op, input)?;
        }
        let mut status = workspace.status();
        status["runtimeRunning"] = json!(false);
        Ok(status)
    }

    fn status(&self) -> Value {
        let mut status=self.registry.as_ref().map(|r|r.status(self.cache_hit)).unwrap_or_else(||json!({
            "compiled":false,"cacheHit":false,"requestedFiles":self.saved.sources.file_paths,
            "files":[],"packages":[],"services":[],"compiledAt":"",
            "summary":{"fileCount":0,"serviceCount":0,"methodCount":0,"messageCount":0,"enumCount":0}
        }));
        status["revision"] = json!(self.saved.revision);
        status["filePaths"] = json!(self.saved.sources.file_paths);
        status["includeDirs"] = json!(self.saved.sources.include_dirs);
        status["runtimeRunning"] = json!(true);
        if let Some(e) = &self.restore_error {
            status["restoreError"] = json!(e)
        }
        status
    }

    fn publish(
        &mut self,
        sources: Sources,
        registry: Option<Registry>,
        hit: bool,
    ) -> Result<Value> {
        let saved = Saved {
            revision: self
                .saved
                .revision
                .checked_add(1)
                .context("配置版本号溢出")?,
            sources,
        };
        write(&self.root.join(ACTIVE), &serde_json::to_vec(&saved)?)?;
        let cache = self.root.join(CACHE);
        if let Some(r) = &registry {
            let _ = saved.sources.cache(&cache, r);
        } else {
            let _ = remove(&cache);
        }
        self.saved = saved;
        self.registry = registry.map(Arc::new);
        self.cache_hit = hit;
        self.restore_error = None;
        Ok(self.status())
    }

    fn change(&mut self, op: &str, mut data: Value) -> Result<Value> {
        if data["revision"].as_u64() != Some(self.saved.revision) {
            return Err(netnexus_contracts::Error::StaleRevision.into());
        }
        match op {
            "clearProtos" => self.publish(Sources::default(), None, false),
            "importProtoProject" => self.import_project(data),
            "compileProtos" => {
                let mut files = uploads(data["files"].take())?;
                let replaced = replacement_roots(data.get("replaceDirs"))?;
                for (path, source) in &self.saved.sources.files {
                    if path
                        .split_once('/')
                        .is_some_and(|(root, _)| replaced.contains(root))
                    {
                        continue;
                    }
                    files.entry(path.clone()).or_insert_with(|| source.clone());
                }
                let file_paths = paths(&data["filePaths"], false)?;
                let include_dirs = paths(&data["includeDirs"], true)?;
                let mut sources = Sources {
                    files,
                    file_paths,
                    include_dirs,
                };
                if data["force"] != true && self.saved.sources == sources && self.registry.is_some()
                {
                    self.cache_hit = true;
                    return Ok(self.status());
                }
                let registry = sources.build()?;
                // Retain import dependencies, but not removed files forever.
                let loaded: HashSet<_> = registry.catalog()["files"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|f| f["path"].as_str())
                    .collect();
                sources
                    .files
                    .retain(|k, _| loaded.contains(k.as_str()) || sources.file_paths.contains(k));
                self.publish(sources, Some(registry), false)
            }
            _ => bail!("未知工作区操作"),
        }
    }

    pub fn registry(&self) -> Result<&Registry> {
        self.registry
            .as_deref()
            .context("请先导入并编译 proto 文件")
    }

    pub fn call(&mut self, op: &str, data: Value) -> Result<Value> {
        let text = |key: &str| data[key].as_str().unwrap_or_default();
        match op {
            "startRuntime" | "getProtoCatalog" | "getProtoConfig" => Ok(self.status()),
            "compileProtos" | "clearProtos" | "importProtoProject" => self.change(op, data),
            "getProtoTreeChildren" => Ok(self.registry()?.tree_children(text("parentKey"))),
            "getProtoNode" => self
                .registry()?
                .tree_node(data["key"].as_str().unwrap_or_else(|| text("fullName"))),
            "getMessageTemplate" => {
                let name = text("typeName");
                Ok(json!({"typeName":name,"template":self.registry()?.template(name)?}))
            }
            "saveProtoProject" => self.save_project(text("name")),
            "listProtoProjects" => self.list_projects(),
            "removeProtoProject" => self.remove_project(text("name")),
            "exportProtoProject" => self.export_project(text("name"), data["archive"] == true),
            _ => bail!("未知 proto 操作"),
        }
    }
}
