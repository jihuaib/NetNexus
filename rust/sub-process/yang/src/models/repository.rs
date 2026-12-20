use super::{digest, items, native, string, workspace_id};
use anyhow::{ensure, Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const MAX_SOURCE_LABEL_BYTES: usize = 32 * 1024;
const MAX_SOURCE_BYTES: usize = 16 * 1024 * 1024;
const MANIFEST: &str = "workspace.json";
const HASH_LENGTH: usize = 64;
const METADATA_VERSION: u64 = 1;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Workspace {
    created_at: Option<String>,
    updated_at: Option<String>,
    pub modules: BTreeMap<String, Module>,
    // The content-addressed cache is shared across profiles. RPC input
    // order, including duplicate imports, belongs to the local repository.
    #[serde(default)]
    pub import_order: Vec<String>,
    pub device: Value,
    pub stale: bool,
    pub compilation: Value,
    pub failed_compile: Value,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Module {
    pub hash: String,
    pub file_name: String,
    pub size: usize,
    imported_at: String,
    origins: Vec<String>,
    pub metadata: Value,
    pub diagnostics: Vec<Value>,
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == HASH_LENGTH && hash.bytes().all(|c| c.is_ascii_hexdigit())
}

pub(super) fn schema_path(workspace: &Path, id: &str) -> Result<PathBuf> {
    ensure!(valid_hash(id), "YANG 编译上下文无效");
    let root = workspace.parent().context("缺少 YANG 工作区路径")?;
    Ok(root.join("cache").join(format!("schema-{id}.json")))
}

pub(super) fn save_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("缺少 YANG 工作区路径")?;
    fs::create_dir_all(parent)?;
    let mut file = NamedTempFile::new_in(parent)?;
    {
        let mut writer = BufWriter::new(&mut file);
        serde_json::to_writer(&mut writer, value)?;
        writer.flush()?;
    }
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

pub(super) fn parse(path: &Path) -> Result<Value> {
    let result = native::metadata(path)?;
    ensure!(
        result["metadataVersion"] == METADATA_VERSION
            && result["source"] == "libyang"
            && result["diagnostics"].is_array()
            && (result["metadata"].is_object()
                || items(&result["diagnostics"])
                    .iter()
                    .any(|d| d["severity"] == "error")),
        "libyang 元数据响应无效"
    );
    Ok(result)
}

impl Module {
    pub fn name(&self) -> &str {
        self.metadata["name"].as_str().unwrap_or(&self.file_name)
    }

    pub fn revision(&self) -> &str {
        string(&self.metadata["revision"])
    }

    pub fn submodule(&self) -> bool {
        self.metadata["kind"] == "submodule"
    }

    // Resolve a stored hash against this profile only. Neither the shared
    // compilation cache nor a remote client supplies a host path.
    pub fn source_path(&self, directory: &Path) -> Result<PathBuf> {
        ensure!(valid_hash(&self.hash), "无效的 YANG 模型引用");
        Ok(std::path::absolute(directory)?.join(format!("{}.yang", self.hash)))
    }

    pub fn source(&self, directory: &Path) -> Result<String> {
        let source = fs::read_to_string(self.source_path(directory)?)?;
        ensure!(
            digest(&source) == self.hash,
            "YANG 模型副本已损坏，请重新导入"
        );
        Ok(source)
    }

    fn view(&self, result: &Value) -> Value {
        let mut entry = serde_json::to_value(self).expect("serializable YANG model");
        let hash = &self.hash;
        let status = result["status"].as_str().unwrap_or("pending");
        let mut fields = json!({
            "id":hash, "moduleId":hash, "contentHash":hash,
            "name":self.name(), "revision":self.revision(), "namespace":string(&self.metadata["namespace"]),
            "features":items(&self.metadata["features"]), "deviations":items(&self.metadata["deviations"]),
            "imports":items(&self.metadata["imports"]), "includes":items(&self.metadata["includes"]),
            "kind":if self.submodule() {"submodule"} else {"module"},
            "isSubmodule":self.submodule(), "submodule":self.submodule(), "isLocal":true,
            "filePath":self.file_name, "localPath":self.file_name,
            "metadataEngine":"libyang-v1", "status":"downloaded",
            "compiled":status == "compiled", "compileStatus":status,
            "compileDiagnostic":result["diagnostic"],
            "compileMessage":string(&result["diagnostic"]["message"]),
            "diagnosticCount":self.diagnostics.len()
        });
        entry
            .as_object_mut()
            .unwrap()
            .append(fields.as_object_mut().unwrap());
        entry
    }

    pub(super) fn store(directory: &Path, input: &Value) -> Result<Self> {
        // Uploaded paths are display labels only. The disk address is always
        // computed here, including for replies from untrusted NETCONF peers.
        let source = input["content"]
            .as_str()
            .or_else(|| input["source"].as_str())
            .or_else(|| input.as_str())
            .context("缺少 YANG 源码")?;
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);
        ensure!(
            source.len() <= MAX_SOURCE_BYTES && !source.contains('\0'),
            "YANG 源码超过 16 MiB 或包含 NUL 字符"
        );
        let hash = digest(source);
        let label = input["fileName"]
            .as_str()
            .or_else(|| input["filePath"].as_str())
            .unwrap_or_default();
        ensure!(label.len() <= MAX_SOURCE_LABEL_BYTES, "YANG 文件名过长");
        let mut file = NamedTempFile::new_in(directory)?;
        file.write_all(source.as_bytes())?;
        let mut response = parse(file.path())?;
        let metadata = response["metadata"].take();
        let file_name = label
            .rsplit(['/', '\\'])
            .next()
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}.yang", metadata["name"].as_str().unwrap_or(&hash)));
        let mut diagnostics = items(&response["diagnostics"]).to_vec();
        for diagnostic in &mut diagnostics {
            diagnostic["source"] = json!(file_name);
            diagnostic["origin"] = json!("libyang-metadata");
        }
        for (field, expected, code) in [
            (
                "name",
                string(&input["expectedName"]),
                "MODULE_NAME_MISMATCH",
            ),
            (
                "revision",
                string(&input["revision"]),
                "MODULE_REVISION_MISMATCH",
            ),
        ] {
            if !expected.is_empty() && metadata[field] != expected {
                diagnostics.push(json!({"severity":"error","code":code,"source":file_name,
                    "line":1,"column":1,"message":format!("设备返回的模型 {field} 与预期 {expected} 不匹配")}));
            }
        }
        file.persist(directory.join(format!("{hash}.yang")))?;
        Ok(Self {
            hash,
            size: source.len(),
            origins: vec![if label.is_empty() {
                file_name.clone()
            } else {
                label.to_string()
            }],
            file_name,
            imported_at: Utc::now().to_rfc3339(),
            metadata,
            diagnostics,
        })
    }
}

impl Workspace {
    pub fn load(directory: &Path) -> Result<Self> {
        let mut ws: Self = match fs::read(directory.join(MANIFEST)) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("无法读取 YANG 工作区索引")?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default())
            }
            Err(error) => return Err(error.into()),
        };
        if ws.import_order.is_empty() && !ws.modules.is_empty() {
            // Older manifests recorded only the first import timestamp.
            let mut entries: Vec<_> = ws.modules.values().collect();
            entries.sort_by_key(|m| &m.imported_at);
            ws.import_order = entries.iter().map(|m| m.hash.clone()).collect();
        }
        if ws.compilation["compileId"].is_string() {
            let status = native::status();
            if ws.compilation["cacheVersion"] != super::compile::CACHE_VERSION
                || ["version", "schemaContractVersion"]
                    .iter()
                    .any(|&k| ws.compilation["compiler"][k] != status[k])
            {
                ws.invalidate();
            }
        }
        Ok(ws)
    }

    pub fn invalidate(&mut self) {
        self.compilation = Value::Null;
        self.failed_compile = Value::Null;
    }

    pub fn save(&mut self, directory: &Path) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        self.created_at.get_or_insert(now.clone());
        self.updated_at = Some(now);
        save_json(&directory.join(MANIFEST), self)
    }

    pub fn import(
        &mut self,
        directory: &Path,
        profile: &str,
        files: &[Value],
        report: &dyn Fn(Value),
    ) -> Result<Value> {
        ensure!(!files.is_empty(), "请选择 YANG 文件");
        fs::create_dir_all(directory)?;
        let mut stored = Vec::new();
        let mut failed = Vec::new();
        for (i, input) in files.iter().enumerate() {
            report(
                json!({"phase":"importing","completed":i,"total":files.len(),
                "percent":1+i*98/files.len(),"currentFile":input["filePath"]}),
            );
            match Module::store(directory, input) {
                Ok(module) => stored.push(module),
                Err(error) => failed.push(json!({"index":i,"expectedName":input["expectedName"],
                    "revision":input["revision"], "source":input["filePath"],"error":error.to_string()})),
            }
        }
        self.commit(directory, profile, stored, failed)
    }

    pub(super) fn commit(
        &mut self,
        directory: &Path,
        profile: &str,
        stored: Vec<Module>,
        failed: Vec<Value>,
    ) -> Result<Value> {
        let mut imported = Vec::new();
        let mut duplicates = 0;
        let mut invalid = 0;
        for mut module in stored {
            let previous = self.modules.get(&module.hash);
            if let Some(stored) = previous {
                duplicates += 1;
                module.imported_at.clone_from(&stored.imported_at);
                for origin in &stored.origins {
                    if !module.origins.contains(origin) {
                        module.origins.push(origin.clone());
                    }
                }
            } else {
                self.import_order.push(module.hash.clone());
            }
            if module.diagnostics.iter().any(|d| d["severity"] == "error") {
                invalid += 1;
            }
            let mut result = module.view(&Value::Null);
            result["deduplicated"] = json!(previous.is_some());
            imported.push(result);
            self.modules.insert(module.hash.clone(), module);
        }
        if !imported.is_empty() {
            self.save(directory)?;
        }
        Ok(
            json!({"imported":imported,"failed":failed,"workspace":self.view(profile),
            "summary":{"discovered":imported.len()+failed.len(),"imported":imported.len(),"failed":failed.len(),
                "deduplicated":duplicates,"invalid":invalid}}),
        )
    }

    pub fn module_source(&self, directory: &Path, data: &Value) -> Result<Value> {
        let hash = data["hash"].as_str().or_else(|| data["moduleId"].as_str());
        let module = if let Some(hash) = hash {
            self.modules.get(hash)
        } else {
            self.modules
                .values()
                .filter(|m| {
                    m.name() == string(&data["name"])
                        && (string(&data["revision"]).is_empty()
                            || m.revision() == data["revision"])
                        && (string(&data["kind"]).is_empty() || m.metadata["kind"] == data["kind"])
                })
                .max_by_key(|m| m.revision())
        }
        .context("当前 Profile 工作区中不存在该 YANG 模型")?;
        Ok(
            json!({"module": module.view(&Value::Null), "source": module.source(directory)?,
            "hash":module.hash,"fileName":module.file_name,"metadata":module.metadata}),
        )
    }

    fn file_results(&self) -> HashMap<&str, &Value> {
        items(&self.compilation["fileResults"])
            .iter()
            .chain(items(&self.failed_compile["fileResults"]))
            .map(|result| (string(&result["hash"]), result))
            .collect()
    }

    pub fn list(&self, data: &Value) -> Vec<Value> {
        let results = self.file_results();
        let query = string(&data["query"]).to_lowercase();
        let mut modules: Vec<_> = self
            .modules
            .values()
            .filter(|m| {
                (query.is_empty() || m.name().to_lowercase().contains(&query))
                    && ["name", "revision", "kind"].iter().all(|&field| {
                        string(&data[field]).is_empty() || m.metadata[field] == data[field]
                    })
                    && data["hashes"]
                        .as_array()
                        .is_none_or(|hashes| hashes.iter().any(|h| h == &m.hash))
            })
            .map(|m| {
                m.view(
                    results
                        .get(m.hash.as_str())
                        .copied()
                        .unwrap_or(&Value::Null),
                )
            })
            .collect();
        modules.sort_by(|a, b| {
            string(&a["name"])
                .cmp(string(&b["name"]))
                .then_with(|| string(&b["revision"]).cmp(string(&a["revision"])))
        });
        modules
    }

    pub fn diagnostics(&self) -> &[Value] {
        items(
            self.failed_compile
                .get("diagnostics")
                .unwrap_or(&self.compilation["diagnostics"]),
        )
    }

    pub fn view(&self, profile: &str) -> Value {
        let id = workspace_id(profile);
        let result = &self.compilation;
        let retained = !self.failed_compile.is_null();
        let files = self.file_results();
        let files: Vec<_> = self
            .modules
            .keys()
            .filter_map(|id| files.get(id.as_str()))
            .collect();
        let device = (!self.device.is_null()).then(|| {
            json!({
                "source":self.device["source"],"contentId":self.device["contentId"],
                "moduleSetId":self.device["moduleSetId"],"schemaStale":self.stale
            })
        });
        let count = |severity: &str| {
            self.diagnostics()
                .iter()
                .filter(|d| d["severity"] == severity)
                .count()
        };
        let schema = &result["schemaTree"];
        json!({
            "profileId":profile, "workspaceId":id, "name":id,
            "createdAt":self.created_at,"updatedAt":self.updated_at,
            "contentHash": digest(self.modules.keys().cloned().collect::<String>()),
            "compileId":string(&result["compileId"]), "compiledAt":result["compiledAt"],
            "success":if retained {json!(false)} else {result["success"].clone()},
            "schemaRetained":retained,"schemaAvailable":result["schemaAvailable"] == true,
            "partialSchema":result["partialSchema"] == true,"deviceModelSet":device,
            "schemaModuleHashes":items(&result["schemaModuleHashes"]),
            "excludedModuleHashes":items(&result["excludedModuleHashes"]),
            "compiler":native::status(),"modules":self.list(&Value::Null),
            "fileResults":files,"diagnostics":self.diagnostics(),
            "diagnosticsTruncated":result["diagnosticsTruncated"] == true,
            "summary":{"moduleCount":self.modules.len(),"nodeCount":schema["nodeCount"].as_u64().unwrap_or_default(),
                "cacheHit":result["cacheHit"]==true, "errors":count("error"),"warnings":count("warning"),
                "compiledFiles":files.iter().filter(|f|f["status"]=="compiled").count(),
                "failedFiles":files.iter().filter(|f|f["status"]=="failed").count()},
            "schemaTree":schema
        })
    }
}
