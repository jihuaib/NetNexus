//! Device model-set identity and revision-aware dependency resolution.
use super::{
    digest, items,
    repository::{Module, Workspace},
    string,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

fn ordered(values: impl Iterator<Item = Value>) -> Value {
    let mut records: Vec<_> = values.collect();
    records.sort_by_cached_key(Value::to_string);
    records.dedup();
    Value::Array(records)
}

fn descriptors(value: &Value) -> Value {
    ordered(items(value).iter().map(|item| {
        json!({
            "name":item.as_str().unwrap_or_else(||string(&item["name"])),
            "revision":string(&item["revision"])
        })
    }))
}

pub(super) fn is_submodule(module: &Value) -> bool {
    module["kind"] == "submodule" || module["submodule"] == true || module["isSubmodule"] == true
}

// A failed query, an empty reply, or capabilities alone cannot invalidate a
// previously authoritative schema. Only compare stable, semantic fields.
pub(super) fn normalize(inventory: &Value) -> Option<Value> {
    if !matches!(
        string(&inventory["source"]),
        "rfc8525" | "rfc7895" | "rfc6022"
    ) {
        return None;
    }
    let modules = ordered(items(&inventory["modules"]).iter()
        .filter(|module| !string(&module["name"]).is_empty())
        .map(|m| json!({
            "name":m["name"],"namespace":string(&m["namespace"]),"revision":string(&m["revision"]),
            "kind":if is_submodule(m) {"submodule"} else {"module"},
            "conformanceType":m["conformanceType"].as_str().unwrap_or("implement"),
            "features":ordered(items(&m["features"]).iter().cloned()),
            "deviations":descriptors(&m["deviations"]),
            "submodules":descriptors(&m["submodules"])
        })));
    if items(&modules).is_empty() {
        return None;
    }
    let mut device = json!({
        "source":inventory["source"], "contentId":string(&inventory["contentId"]),
        "moduleSetId":string(&inventory["moduleSetId"]), "modules":modules,
        "schemas": ordered(items(&inventory["schemas"]).iter().filter(|s|s["moduleSets"].is_array())
            .map(|s|json!({"name":s["name"],"moduleSets":ordered(items(&s["moduleSets"]).iter().cloned())}))),
        "datastores": ordered(items(&inventory["datastores"]).iter()
            .map(|s|json!({"name":s["name"],"schema":s["schema"]})))
    });
    device["fingerprint"] = json!(digest(device.to_string()));
    Some(device)
}

impl Workspace {
    pub fn update_device(&mut self, inventory: &Value) -> bool {
        let Some(device) = normalize(inventory) else {
            return false;
        };
        if self.device["fingerprint"] == device["fingerprint"] {
            return false;
        }
        let changed = !self.device.is_null();
        self.device = device;
        if !self.compilation.is_null() {
            let catalog = Catalog::new(self);
            let eligible = catalog.eligible();
            if changed
                || items(&self.compilation["schemaModuleHashes"])
                    .iter()
                    .any(|hash| !eligible.contains(string(hash)))
            {
                self.invalidate();
                self.stale = true;
            }
        }
        true
    }
}

type ModuleKey<'a> = (&'a str, bool);
pub(super) type Selection = BTreeSet<String>;

pub(super) struct Catalog<'a> {
    local: BTreeMap<ModuleKey<'a>, Vec<&'a Module>>,
    advertised: BTreeMap<ModuleKey<'a>, Vec<&'a Value>>,
    workspace: &'a Workspace,
}

impl<'a> Catalog<'a> {
    pub fn new(workspace: &'a Workspace) -> Self {
        Self::from_selection(workspace, None)
    }

    pub fn from_selection(workspace: &'a Workspace, selected: Option<&Selection>) -> Self {
        let mut catalog = Self {
            local: BTreeMap::new(),
            advertised: BTreeMap::new(),
            workspace,
        };
        for module in workspace
            .modules
            .values()
            .filter(|m| selected.is_none_or(|set| set.contains(&m.hash)))
        {
            catalog
                .local
                .entry((module.name(), module.submodule()))
                .or_default()
                .push(module);
        }
        for module in items(&workspace.device["modules"]) {
            let key = (string(&module["name"]), is_submodule(module));
            catalog.advertised.entry(key).or_default().push(module);
            // RFC 6022 doesn't distinguish between modules and submodules.
            if workspace.device["source"] == "rfc6022" {
                catalog
                    .advertised
                    .entry((key.0, !key.1))
                    .or_default()
                    .push(module);
            }
            for sub in items(&module["submodules"]) {
                catalog
                    .advertised
                    .entry((string(&sub["name"]), true))
                    .or_default()
                    .push(sub);
            }
        }
        catalog
    }

    fn advertised(&self, m: &Module, fallback: bool) -> bool {
        self.advertised
            .get(&(m.name(), m.submodule()))
            .map_or(fallback, |candidates| {
                candidates.iter().any(|candidate| {
                    (string(&candidate["revision"]).is_empty()
                        || m.revision() == candidate["revision"])
                        && (m.submodule()
                            || string(&candidate["namespace"]).is_empty()
                            || m.metadata["namespace"] == candidate["namespace"])
                })
            })
    }

    pub fn eligible(&self) -> Selection {
        if self.workspace.device.is_null() {
            return self.workspace.modules.keys().cloned().collect();
        }
        self.closure(
            self.workspace
                .modules
                .values()
                .filter(|m| self.advertised(m, false)),
        )
    }

    fn dependency(&self, name: &str, revision: &str, submodule: bool) -> Option<&'a Module> {
        self.local
            .get(&(name, submodule))?
            .iter()
            .copied()
            .filter(|candidate| {
                if revision.is_empty() {
                    self.advertised(candidate, true)
                } else {
                    revision == candidate.revision()
                }
            })
            .max_by_key(|m| m.revision())
    }

    pub fn resolve(&self, requested: &Value) -> Option<&'a Module> {
        let key = requested
            .as_str()
            .or_else(|| requested["hash"].as_str())
            .or_else(|| requested["id"].as_str())
            .unwrap_or_default();
        let name = requested["name"]
            .as_str()
            .or_else(|| requested["moduleName"].as_str())
            .or_else(|| requested["module"].as_str());
        let revision = requested["revision"]
            .as_str()
            .unwrap_or_else(|| string(&requested["revisionDate"]));
        if let Some(m) = self.workspace.modules.get(key) {
            return (name.is_none_or(|n| n == m.name())
                && (revision.is_empty() || revision == m.revision()))
            .then_some(m);
        }
        if requested["hash"].is_string() {
            return None;
        }
        let name = name.unwrap_or(key);
        self.dependency(name, revision, is_submodule(requested))
            .or_else(|| self.dependency(name, revision, true))
    }

    pub fn closure(&self, roots: impl IntoIterator<Item = &'a Module>) -> Selection {
        let mut queue: VecDeque<_> = roots.into_iter().collect();
        let mut selected = Selection::new();
        while let Some(module) = queue.pop_front() {
            if !selected.insert(module.hash.clone()) {
                continue;
            }
            for (field, submodule) in [("imports", false), ("includes", true)] {
                for dep in items(&module.metadata[field]) {
                    queue.extend(self.dependency(
                        string(&dep["name"]),
                        string(&dep["revisionDate"]),
                        submodule,
                    ));
                }
            }
            if module.submodule() {
                queue.extend(self.dependency(string(&module.metadata["belongsTo"]), "", false));
            }
        }
        selected
    }
}

impl Catalog<'_> {
    pub fn graph(&self, modules: &[&Module], diagnostics: &mut Vec<Value>) -> Value {
        let mut nodes = Vec::new();
        let mut edges = Vec::new();
        let mut missing = Vec::new();
        let mut names = BTreeSet::new();
        let mut adjacency: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for m in modules {
            nodes.push(
                json!({"id":m.hash,"hash":m.hash,"name":m.name(),"revision":m.revision(),
                "kind":m.metadata["kind"],"fileName":m.file_name}),
            );
            if !names.insert((m.name(), m.revision(), m.submodule())) {
                diagnostics.push(json!({"code":"DUPLICATE_REVISION","severity":"error",
                    "source":m.file_name,"message":format!("{}@{} 存在不同的源文件",m.name(),m.revision()),
                    "origin":"repository-index","authoritative":false}));
            }
            let mut add = |kind: &str, name: &str, revision: &str| {
                let target = self.dependency(name, revision, kind == "include");
                let edge = json!({"from":m.hash,"to":target.map(|d|&d.hash),"name":name,"type":kind,
                    "revisionDate":(!revision.is_empty()).then_some(revision),"resolved":target.is_some()});
                if let Some(module) = target {
                    if kind != "belongs-to" {
                        adjacency
                            .entry(m.hash.as_str())
                            .or_default()
                            .push(&module.hash);
                    }
                } else {
                    missing.push(edge.clone());
                    diagnostics.push(json!({"code":"MISSING_DEPENDENCY","dependency":edge,"severity":"error",
                        "message":format!("{} 依赖 {} {}",m.name(),name,revision),"source":m.file_name,
                        "origin":"repository-index","authoritative":false}));
                }
                edges.push(edge);
            };
            for (field, kind) in [("imports", "import"), ("includes", "include")] {
                for dependency in items(&m.metadata[field]) {
                    add(
                        kind,
                        string(&dependency["name"]),
                        string(&dependency["revisionDate"]),
                    );
                }
            }
            if m.submodule() {
                add("belongs-to", string(&m.metadata["belongsTo"]), "");
            }
        }

        // Track the active path explicitly: deep import graphs are untrusted.
        let mut visited = BTreeSet::new();
        let mut active = BTreeSet::new();
        for m in modules {
            let mut pending = vec![(m.hash.as_str(), false)];
            while let Some((hash, finished)) = pending.pop() {
                if finished {
                    active.remove(hash);
                    continue;
                }
                if active.contains(hash) {
                    diagnostics.push(json!({"code":"DEPENDENCY_CYCLE","severity":"warning",
                        "source":m.file_name,"message":format!("{} 存在循环依赖",self.workspace.modules[hash].name()),
                        "origin":"repository-index","authoritative":false}));
                }
                if !visited.insert(hash) {
                    continue;
                }
                active.insert(hash);
                pending.push((hash, true));
                if let Some(next) = adjacency.get(hash) {
                    pending.extend(next.iter().map(|id| (*id, false)));
                }
            }
        }
        json!({"nodes":nodes,"edges":edges,"missing":missing})
    }
}
