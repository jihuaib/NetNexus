//! Controlled input directory for libyang. Only the selected dependency
//! closure is visible. Never accept a search path from the browser or device.
use super::{
    device::{Catalog, Selection},
    items,
    repository::{Module, Workspace},
    string,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

pub(super) struct Inputs {
    directory: TempDir,
    paths: BTreeMap<String, PathBuf>,
    pub unavailable: BTreeMap<String, Value>,
    pub features: Vec<String>,
    pub deviations: Deviations,
}

#[derive(Default)]
pub(super) struct Deviations {
    pub hashes: Selection,
    pub diagnostics: Vec<Value>,
}

impl Deviations {
    pub fn resolve(catalog: &Catalog, requested: &Value) -> Self {
        let mut selected = Self::default();
        if requested.is_null() {
            return selected;
        }
        for item in requested
            .as_array()
            .map_or(std::slice::from_ref(requested), Vec::as_slice)
        {
            // File paths supplied by a remote browser have no authority on
            // this host. Import the contents, then address them by hash/name.
            let path = item.get("path").is_some_and(Value::is_string)
                || item.get("filePath").is_some_and(Value::is_string)
                || string(item).contains(['/', '\\']);
            if let Some(m) = catalog
                .resolve(item)
                .filter(|m| !path && m.metadata["kind"] == "module")
            {
                selected.hashes.insert(m.hash.clone());
            } else {
                selected
                    .diagnostics
                    .push(json!({"code":"DEVIATION_NOT_FOUND","severity":"error",
                    "message":"找不到本地 deviation 模型，请导入文件后按名称或哈希指定",
                    "origin":"compiler-host","authoritative":true}));
            }
        }
        selected
    }
}

fn feature_args<'a>(
    features: &Value,
    modules: impl Iterator<Item = &'a Module> + Clone,
) -> Vec<String> {
    let mut enabled = BTreeMap::<String, BTreeSet<String>>::new();
    let mut add = |name: &str, features: &str| {
        if !name.is_empty() {
            enabled.entry(name.into()).or_default().extend(
                features
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            );
        }
    };
    for entry in features
        .as_array()
        .map_or(std::slice::from_ref(features), Vec::as_slice)
    {
        if let Some(key) = entry.as_str() {
            if let Some((name, values)) = key.split_once(':') {
                add(name, values);
            } else {
                for m in modules
                    .clone()
                    .filter(|m| items(&m.metadata["features"]).contains(entry))
                {
                    add(m.name(), key);
                }
            }
        } else if let Some(name) = entry["module"]
            .as_str()
            .or(entry["moduleName"].as_str())
            .or(entry["name"].as_str())
        {
            let values = entry
                .get("features")
                .or_else(|| entry.get("enabled"))
                .unwrap_or(&entry["feature"]);
            add(name, string(values));
            for feature in items(values) {
                add(name, string(feature));
            }
        }
    }
    enabled
        .into_iter()
        .map(|(name, values)| {
            format!(
                "{name}:{}",
                values.into_iter().collect::<Vec<_>>().join(",")
            )
        })
        .collect()
}

impl Inputs {
    pub fn new(
        directory: &Path,
        workspace: &Workspace,
        selected: &Selection,
        features: &Value,
    ) -> Result<Self> {
        let tmp = TempDir::new_in(directory)?;
        let mut paths = BTreeMap::new();
        let mut unavailable = BTreeMap::new();
        let modules = selected
            .iter()
            .filter_map(|hash| workspace.modules.get(hash));
        let features = feature_args(features, modules.clone());
        for model in modules.clone() {
            if !model.metadata.is_object() {
                continue;
            }
            let source =
                match model.source(directory) {
                    Ok(source) => source,
                    Err(error) => {
                        unavailable.insert(model.hash.clone(), json!({
                        "severity":"error","code":"SOURCE_READ_FAILED","source":model.file_name,
                        "origin":"compiler-host","authoritative":true,
                        "message":format!("无法读取 {}: {error}",model.file_name)
                    }));
                        continue;
                    }
                };
            let name = model.name();
            let revision = model.revision();
            ensure!(
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                    && revision.bytes().all(|b| b.is_ascii_digit() || b == b'-'),
                "YANG 模型标识无效"
            );
            let filename = if revision.is_empty() {
                format!("{name}.yang")
            } else {
                format!("{name}@{revision}.yang")
            };
            let mut output = tmp.path().join(filename);
            if output.exists() {
                output = tmp.path().join(format!("{name}-{}.yang", model.hash));
            }
            fs::write(&output, source)?;
            paths.insert(model.hash.clone(), output);
        }
        if !unavailable.is_empty() {
            // A builtin of a different revision cannot stand in for a
            // damaged local model. Exclude its reverse dependencies too.
            let catalog = Catalog::from_selection(workspace, Some(selected));
            for m in modules {
                let blocked = catalog
                    .closure([m])
                    .iter()
                    .find_map(|h| unavailable.get(h).cloned());
                if let Some(diagnostic) = blocked {
                    if let Some(path) = paths.remove(&m.hash) {
                        fs::remove_file(path)?;
                    }
                    unavailable.entry(m.hash.clone()).or_insert(diagnostic);
                }
            }
        }
        Ok(Self {
            directory: tmp,
            paths,
            unavailable,
            features,
            deviations: Deviations::default(),
        })
    }

    pub fn require_available(&self) -> Result<()> {
        if let Some(error) = self.unavailable.values().next() {
            anyhow::bail!("{}", string(&error["message"]));
        }
        Ok(())
    }

    pub fn search(&self) -> [PathBuf; 1] {
        [self.directory.path().to_path_buf()]
    }

    pub fn paths(&self, roots: &[&Module]) -> Result<Vec<PathBuf>> {
        roots
            .iter()
            .map(|m| {
                self.paths
                    .get(&m.hash)
                    .cloned()
                    .context("YANG 模型编译上下文已失效")
            })
            .collect()
    }

    // Implemented repository modules already contribute their own deviations.
    // On a reduced retry a configured deviation may no longer be a root.
    pub fn deviation_paths(&self, roots: &[&Module]) -> Result<Vec<PathBuf>> {
        self.deviations
            .hashes
            .iter()
            .filter(|&hash| !roots.iter().any(|m| &m.hash == hash))
            .map(|hash| {
                self.paths
                    .get(hash)
                    .cloned()
                    .context("deviation 上下文已失效")
            })
            .collect()
    }

    // With no -F set libyang enables features by default. Preserve explicit
    // filtering when a reduced compilation has no features of its own.
    pub fn scoped_features(
        &self,
        workspace: &Workspace,
        hashes: &Selection,
        root: &Module,
    ) -> Vec<String> {
        let mut names = BTreeSet::new();
        for module in hashes.iter().filter_map(|h| workspace.modules.get(h)) {
            names.insert(module.name());
            names.extend(
                items(&module.metadata["imports"])
                    .iter()
                    .map(|i| string(&i["name"])),
            );
        }
        let mut features: Vec<_> = self
            .features
            .iter()
            .filter(|spec| {
                spec.split_once(':')
                    .is_some_and(|(name, _)| names.contains(name))
            })
            .cloned()
            .collect();
        if features.is_empty() && !self.features.is_empty() {
            features.push(format!("{}:", root.name()));
        }
        features
    }

    pub fn descriptors(&self) -> Vec<Value> {
        self.paths
            .keys()
            .map(|hash| json!({"hash":hash, "externalDeviation":false}))
            .collect()
    }
}
