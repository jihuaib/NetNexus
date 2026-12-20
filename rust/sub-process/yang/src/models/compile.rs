//! Compile an aggregate first. Only retry roots individually on failure. A
//! partial tree must itself have passed a single authoritative compilation.
use super::{
    device::{Catalog, Selection},
    digest,
    inputs::{Deviations, Inputs},
    items, native,
    repository::{save_json, schema_path, Module, Workspace},
    string, SCHEMA_ROOT,
};
use anyhow::{ensure, Context, Result};
use chrono::Utc;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
};

const SCHEMA_VERSION: u64 = 3;
pub(super) const CACHE_VERSION: u64 = 2;

pub(super) fn check_schema(tree: &Value) -> Result<()> {
    let nodes = tree["nodes"]
        .as_object()
        .context("缺少有效 Schema 节点索引")?;
    let children = tree["childIndex"]
        .as_object()
        .context("缺少 Schema 子节点索引")?;
    ensure!(
        tree["authoritative"] == true
            && tree["schemaVersion"] == SCHEMA_VERSION
            && tree["source"] == "libyang-effective"
            && tree["scope"] == "core-effective-schema"
            && tree["rootId"] == SCHEMA_ROOT
            && tree["roots"].is_array()
            && tree["nodeCount"] == nodes.len()
            && tree["roots"] == tree["childIndex"][SCHEMA_ROOT],
        "libyang Schema 版本或格式无效"
    );
    let mut visited = HashSet::new();
    let mut pending = vec![SCHEMA_ROOT];
    while let Some(parent) = pending.pop() {
        for child in children
            .get(parent)
            .and_then(Value::as_array)
            .context("Schema 子节点缺失")?
        {
            let id = string(child);
            let entry = &tree["nodes"][id];
            ensure!(
                !id.is_empty()
                    && visited.insert(id)
                    && entry["id"] == id
                    && entry["parentId"] == parent
                    && entry["childCount"] == items(&tree["childIndex"][id]).len(),
                "Schema 节点索引损坏"
            );
            pending.push(id);
        }
    }
    ensure!(visited.len() == nodes.len(), "Schema 含不可达节点");
    Ok(())
}

fn error(code: &str, message: &str) -> Value {
    json!({"severity":"error","origin":"compiler-host","code":code,"message":message,"authoritative":true})
}

fn fatal(d: &Value) -> bool {
    d["severity"] == "error" && d["authoritative"] != false
}

fn run(
    inputs: &Inputs,
    roots: &[&Module],
    features: &[String],
    diagnostics: &mut Vec<Value>,
    origin: &str,
) -> Result<Option<Value>> {
    if !inputs.deviations.diagnostics.is_empty() {
        diagnostics.extend(inputs.deviations.diagnostics.iter().cloned());
        return Ok(None);
    }
    if roots.is_empty() {
        diagnostics.push(error(
            "NO_TOP_LEVEL_YANG_MODULE",
            "没有可编译的顶层 YANG 模型",
        ));
        return Ok(None);
    }
    let mut result = native::compile(
        &inputs.paths(roots)?,
        &inputs.search(),
        features,
        &inputs.deviation_paths(roots)?,
    )?;
    let valid = result["valid"] == true;
    if let Some(errors) = result["diagnostics"].take().as_array_mut() {
        for d in errors {
            d["origin"] = json!(origin);
            d["authoritative"] = json!(true);
            if roots.len() == 1 {
                d["source"] = json!(roots[0].file_name);
            }
            diagnostics.push(d.take());
        }
    }
    if !valid {
        if !diagnostics.iter().any(fatal) {
            diagnostics.push(error("LIBYANG_SCHEMA_FAILED", "libyang Schema 编译失败"));
        }
        return Ok(None);
    }
    check_schema(&result)?;
    Ok(Some(result))
}

fn reusable_tree(cache: &Path, record: &Value) -> Option<Value> {
    if record["schemaAvailable"] != true
        || record["schemaCompiler"]["succeeded"] != true
        || record["schemaTree"]["authoritative"] != true
        || record["schemaTree"]["source"] != "libyang-effective"
        || record["schemaTree"]["moduleHashes"] != record["schemaModuleHashes"]
        || record["schemaCompiler"]["moduleHashes"] != record["schemaModuleHashes"]
        || (record["success"] != true && record["partialSchema"] != true)
    {
        return None;
    }
    let bytes = fs::read(cache).ok()?;
    let tree = serde_json::from_slice::<Value>(&bytes).ok()?;
    check_schema(&tree).ok()?;
    let descriptor = &record["schemaTree"];
    if tree["nodeCount"] != descriptor["nodeCount"]
        || items(&tree["roots"]).len() != items(&descriptor["roots"]).len()
        || items(&tree["roots"])
            .iter()
            .zip(items(&descriptor["roots"]))
            .any(|(id, root)| tree["nodes"][string(id)] != *root)
    {
        return None;
    }
    Some(tree)
}

impl Workspace {
    pub fn restore_tree(&self, directory: &Path, cache: &Path) -> Result<Value> {
        if let Some(tree) = reusable_tree(cache, &self.compilation) {
            return Ok(tree);
        }
        // Recover a missing/corrupt cache from the immutable manifest unit,
        // never from all files (additive imports may have occurred since).
        let selected: Selection = items(&self.compilation["schemaCompiler"]["schemaInputs"])
            .iter()
            .map(|input| string(&input["hash"]).to_owned())
            .collect();
        let roots: Vec<_> = items(&self.compilation["schemaModuleHashes"])
            .iter()
            .map(|hash| {
                self.modules
                    .get(string(hash))
                    .context("已编译模型不存在，请重新编译")
            })
            .collect::<Result<_>>()?;
        let mut inputs = Inputs::new(
            directory,
            self,
            &selected,
            &self.compilation["schemaCompiler"]["features"],
        )?;
        inputs.require_available()?;
        inputs.deviations.hashes = items(&self.compilation["schemaCompiler"]["deviations"])
            .iter()
            .map(|h| string(h).to_owned())
            .collect();
        let mut diagnostics = Vec::new();
        let tree = run(
            &inputs,
            &roots,
            &inputs.features,
            &mut diagnostics,
            "restore",
        )?
        .context("无法使用已保存模型恢复有效 Schema，请重新编译")?;
        ensure!(
            tree["nodeCount"] == self.compilation["schemaTree"]["nodeCount"],
            "恢复的 Schema 与上次编译不一致"
        );
        save_json(cache, &tree)?;
        Ok(tree)
    }

    fn selection(&self, data: &Value) -> Result<(Selection, Deviations)> {
        ensure!(!self.modules.is_empty(), "请先下载或导入 YANG 模型");
        let catalog = Catalog::new(self);
        let eligible = catalog.eligible();
        let requested = items(
            data.get("hashes")
                .or_else(|| data.get("moduleIds"))
                .unwrap_or(&data["modules"]),
        );
        let mut selected = if requested.is_empty() {
            eligible.clone()
        } else {
            catalog.closure(requested.iter().filter_map(|r| catalog.resolve(r)))
        };
        ensure!(
            !selected.is_empty(),
            "没有匹配的本地 YANG 模型，请获取设备列表并下载当前版本"
        );
        let deviations = Deviations::resolve(&catalog, &data["deviations"]);
        selected.extend(catalog.closure(deviations.hashes.iter().map(|h| &self.modules[h])));
        ensure!(
            selected.is_subset(&eligible),
            "所选模型与当前设备模型集不匹配，请获取设备列表并下载当前版本"
        );
        if !requested.is_empty()
            && !self.stale
            && data["replaceContext"] != true
            && self.compilation["schemaAvailable"] == true
        {
            let prior = catalog.closure(
                items(&self.compilation["schemaModuleHashes"])
                    .iter()
                    .filter_map(|h| self.modules.get(string(h))),
            );
            if prior.is_subset(&eligible) {
                selected.extend(prior);
            }
        }
        Ok((selected, deviations))
    }

    pub fn compile(
        &mut self,
        directory: &Path,
        data: &Value,
        progress: &dyn Fn(Value),
    ) -> Result<(Value, Option<Value>)> {
        progress(json!({"phase":"preparing","percent":1}));
        let (selected, deviations) = self.selection(data)?;
        let compiler = native::status();
        progress(json!({"phase":"runtime","percent":3,"message":"libyang"}));
        let mut inputs = Inputs::new(directory, self, &selected, &data["features"])?;
        inputs.deviations = deviations;
        if let Some(error) = inputs
            .deviations
            .hashes
            .iter()
            .find_map(|h| inputs.unavailable.get(h))
        {
            inputs.deviations.diagnostics.push(error.clone());
        }
        // Labels and import diagnostics occur in public file results. Keep
        // them in the key so another workspace cannot see a prior label.
        let sources: Vec<_> = selected
            .iter()
            .map(|h| {
                let m = &self.modules[h];
                (h, &m.file_name, &m.diagnostics)
            })
            .collect();
        let hash = digest(json!({
            "version":CACHE_VERSION,"compiler":compiler["version"],"contract":compiler["schemaContractVersion"],
            "device":self.device["fingerprint"],"inputs":sources,"features":inputs.features,"unavailable":inputs.unavailable,
            "deviations":inputs.deviations.hashes,"deviationErrors":inputs.deviations.diagnostics
        }).to_string());
        let schema_file = schema_path(directory, &hash)?;
        let cache_file = schema_file.with_file_name(format!("compile-{hash}.json"));
        let cached = if data["force"] != true && schema_file.is_file() {
            fs::read(&cache_file)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .filter(|record| {
                    record["compileId"] == hash
                        && record["cacheVersion"] == CACHE_VERSION
                        && items(&record["moduleHashes"])
                            .iter()
                            .map(string)
                            .eq(selected.iter().map(String::as_str))
                })
                .and_then(|record| reusable_tree(&schema_file, &record).map(|tree| (record, tree)))
        } else {
            None
        };
        let (result, tree) = if let Some((mut record, tree)) = cached {
            record["cacheHit"] = json!(true);
            progress(json!({"phase":"cache-hit","percent":98}));
            (record, Some(tree))
        } else {
            let (record, tree) = self.compile_inputs(&inputs, &selected, &hash, progress)?;
            if let Some(tree) = &tree {
                progress(json!({"phase":"caching","percent":98}));
                save_json(&schema_file, tree)?;
                save_json(&cache_file, &record)?;
            }
            (record, tree)
        };
        if result["schemaAvailable"] == false
            && self.compilation["schemaAvailable"] == true
            && !self.stale
        {
            self.failed_compile = result.clone();
        } else {
            self.stale = false;
            self.compilation = result.clone();
            self.failed_compile = Value::Null;
        }
        self.save(directory)?;
        let mut result = result;
        result["modules"] = Value::Array(
            self.list(&Value::Null)
                .into_iter()
                .filter(|m| selected.contains(string(&m["hash"])))
                .collect(),
        );
        Ok((result, tree))
    }

    fn compile_inputs(
        &self,
        inputs: &Inputs,
        selected: &Selection,
        hash: &str,
        progress: &dyn Fn(Value),
    ) -> Result<(Value, Option<Value>)> {
        let mut modules: Vec<_> = selected.iter().map(|h| &self.modules[h]).collect();
        modules.sort_by_key(|m| (m.name(), m.revision()));
        let total = modules.len();
        let catalog = Catalog::from_selection(self, Some(selected));
        let mut diagnostics = Vec::new();
        for (index, m) in modules.iter().enumerate() {
            progress(
                json!({"phase":"parsing","total":total,"completed":index+1,"percent":5+index*40/total,
                "currentHash":m.hash,"currentFile":m.file_name,"currentName":m.name(),"currentRevision":m.revision(),"fileStatus":"parsed"}),
            );
            if let Some(error) = inputs.unavailable.get(&m.hash) {
                if !diagnostics.contains(error) {
                    diagnostics.push(error.clone());
                }
                continue;
            }
            diagnostics.extend(
                m.diagnostics
                    .iter()
                    .filter(|d| d["origin"] == "libyang-metadata")
                    .cloned(),
            );
        }
        progress(json!({"phase":"dependencies","percent":45}));
        let graph = catalog.graph(&modules, &mut diagnostics);
        let roots: Vec<_> = modules
            .iter()
            .copied()
            .filter(|m| m.metadata["kind"] == "module" && !inputs.unavailable.contains_key(&m.hash))
            .collect();
        progress(json!({"phase":"external","percent":50}));
        let mut tree = run(
            inputs,
            &roots,
            &inputs.features,
            &mut diagnostics,
            "libyang",
        )?;
        let success = tree.is_some() && !diagnostics.iter().any(fatal);
        let aggregate = tree.is_some();
        progress(json!({"phase":"schema","percent":70}));

        let mut failures = BTreeMap::new();
        let mut good = Vec::new();
        let mut excluded: std::collections::BTreeSet<_> = modules
            .iter()
            .filter(|m| m.metadata["kind"] == "module" && inputs.unavailable.contains_key(&m.hash))
            .map(|m| &m.hash)
            .collect();
        for (i, module) in roots.iter().copied().enumerate() {
            if success {
                good.push(module);
                continue;
            }
            let mut errors = Vec::new();
            let scope = catalog.closure([module]);
            let features = inputs.scoped_features(self, &scope, module);
            let valid = run(inputs, &[module], &features, &mut errors, "file-validation")?
                .is_some()
                && !errors.iter().any(fatal);
            if valid {
                good.push(module);
            } else {
                excluded.insert(&module.hash);
                if let Some(d) = errors.iter().find(|d| fatal(d)) {
                    failures.insert(&module.hash, d.clone());
                }
            }
            progress(
                json!({"phase":"file-validation","percent":70+(i+1)*17/roots.len(),"completed":i+1,"total":roots.len(),
                "currentHash":module.hash,"currentFile":module.file_name,"currentName":module.name(),
                "fileStatus":if valid{"compiled"} else {"failed"},"diagnostic":failures.get(&module.hash)}),
            );
        }

        let included = catalog.closure(good.iter().copied());
        let mut files = Vec::new();
        for (i, m) in modules.iter().enumerate() {
            let valid = if m.submodule() {
                success || included.contains(&m.hash)
            } else {
                m.metadata["kind"] == "module" && !excluded.contains(&m.hash)
            };
            let status = if valid { "compiled" } else { "failed" };
            let diagnostic = if valid {
                None
            } else {
                failures
                    .get(&m.hash)
                    .or_else(|| inputs.unavailable.get(&m.hash))
                    .or_else(|| m.diagnostics.iter().find(|d| fatal(d)))
                    .or_else(|| diagnostics.iter().find(|d| fatal(d)))
            };
            files.push(
                json!({"hash":m.hash,"id":m.hash,"moduleId":m.hash,"name":m.name(),
                "revision":m.revision(),"kind":m.metadata["kind"],"fileName":m.file_name,
                "status":status,"compileStatus":status,"compiled":valid,"diagnostic":diagnostic,
                "diagnosticCount":m.diagnostics.len().max(usize::from(diagnostic.is_some()))}),
            );
            progress(
                json!({"phase":"file-result","percent":88+(i+1)*7/total,"completed":i+1,"total":total,
                "currentFile":m.file_name,"currentHash":m.hash,"currentName":m.name(),"currentRevision":m.revision(),
                "fileStatus":status,"diagnostic":diagnostic}),
            );
        }
        let mut features = inputs.features.clone();
        if !good.is_empty() && !excluded.is_empty() {
            progress(json!({"phase":"partial-schema","percent":96}));
            features = inputs.scoped_features(self, &included, good[0]);
            if let Some(reduced) =
                run(inputs, &good, &features, &mut diagnostics, "partial-schema")?
            {
                tree = Some(reduced);
            }
        }

        let available = tree.is_some();
        let partial = !success && available;
        let hashes: Vec<_> = good.iter().filter(|_| available).map(|m| &m.hash).collect();
        let descriptor = tree.as_ref().map(|tree| {
            let roots: Vec<_> = items(&tree["roots"])
                .iter()
                .map(|id| &tree["nodes"][string(id)])
                .collect();
            json!({"authoritative":true,"source":"libyang-effective","scope":tree["scope"],"partial":partial,
                "rootId":SCHEMA_ROOT,"roots":roots,"nodeCount":tree["nodeCount"],"moduleHashes":hashes,
                "excludedModuleHashes":excluded})
        });
        let count = |level: &str| {
            diagnostics
                .iter()
                .filter(|d| d["severity"] == level)
                .count()
        };
        let compiled = files.iter().filter(|f| f["compiled"] == true).count();
        let schema_compiler = json!({"engine":"libyang","invoked":!roots.is_empty(),"succeeded":available,
            "features":features,"deviations":inputs.deviations.hashes,"partial":partial,
            "moduleHashes":hashes,"excludedModuleHashes":excluded,"schemaInputs":inputs.descriptors()});
        let record = json!({
            "success":success,"schemaAvailable":available,"partialSchema":partial,
            "cacheHit":false,"cacheVersion":CACHE_VERSION,"compileId":hash,"contentHash":digest(selected.iter().cloned().collect::<String>()),
            "contextHash":hash,"compiledAt":Utc::now().to_rfc3339(),
            "moduleHashes":selected,"schemaModuleHashes":hashes,"excludedModuleHashes":excluded,
            "fileResults":files,"diagnostics":diagnostics,"dependencyGraph":graph,"schemaTree":descriptor,
            "externalCompiler":{"engine":"libyang","invoked":!roots.is_empty(),"succeeded":aggregate,"features":inputs.features,
                "deviations":inputs.deviations.hashes,"schemaInputs":inputs.descriptors()},
            "schemaCompiler":schema_compiler,"compiler":native::status(),
            "validation":{"authoritative":true,"engine":"libyang","succeeded":success,"schemaAvailable":available,"partial":partial},
            "summary":{"requested":total,"parsed":total-inputs.unavailable.len(),"modules":roots.len(),"submodules":modules.iter().filter(|m|m.submodule()).count(),
                "errors":count("error"),"warnings":count("warning"),"compiledFiles":compiled,"failedFiles":total-compiled,
                "authoritativeErrors":diagnostics.iter().filter(|d|fatal(d)).count(),"missingDependencies":items(&graph["missing"]).len(),
                "indexErrors":diagnostics.iter().filter(|d|d["severity"]=="error"&&!fatal(d)).count(),
                "schemaNodes":descriptor.as_ref().and_then(|d|d["nodeCount"].as_u64()).unwrap_or_default(),
                "schemaModules":hashes.len(),"excludedModules":excluded.len(),"partialSchema":partial,
                "nodeCount":descriptor.as_ref().map(|d|&d["nodeCount"])}
        });
        Ok((record, tree))
    }
}
