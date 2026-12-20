//! Discover the transitive import/include set as schemas arrive. Network I/O
//! never holds the workspace lock. Only publish imported files if the model
//! inventory and workspace generation are still current.
use super::{
    device, items, profile_id,
    repository::{Module, Workspace},
    string, workspace_id, Models,
};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    future::Future,
    sync::Arc,
};
use tempfile::TempDir;

const PASSWORD_CHANGE: &str = "NETCONF_INITIAL_PASSWORD_CHANGE_REQUIRED";
const MAX_DOWNLOAD_MODULES: usize = 100_000;
const MAX_DEVICE_SCHEMA_BYTES: usize = 8 * 1024 * 1024;

fn name(m: &Value) -> &str {
    m.as_str()
        .or_else(|| m["name"].as_str())
        .unwrap_or_else(|| string(&m["identifier"]))
}
fn revision(m: &Value) -> &str {
    m["revision"]
        .as_str()
        .or(m["version"].as_str())
        .unwrap_or_else(|| string(&m["revisionDate"]))
}

#[derive(Default)]
struct Queue {
    models: BTreeMap<(String, bool), BTreeMap<String, Value>>,
    pending: VecDeque<Value>,
    seen: BTreeSet<(String, String)>,
}

impl Queue {
    fn insert(&mut self, m: &Value, submodule: bool) {
        self.models
            .entry((name(m).to_owned(), submodule))
            .or_default()
            .insert(revision(m).to_owned(), m.clone());
    }

    fn enqueue(&mut self, item: &Value, submodule: bool) -> Result<()> {
        let id = name(item);
        if id.is_empty() {
            return Ok(());
        }
        let candidates = self.models.get(&(id.to_owned(), submodule));
        let target = candidates
            .and_then(|revisions| {
                if revision(item).is_empty() {
                    revisions.last_key_value().map(|(_, v)| v)
                } else {
                    revisions.get(revision(item))
                }
            })
            .unwrap_or(item);
        let key = (id.to_owned(), revision(target).to_owned());
        if !self.seen.insert(key) {
            return Ok(());
        }
        ensure!(
            self.seen.len() <= MAX_DOWNLOAD_MODULES,
            "YANG 依赖数量超过上限"
        );
        let mut descriptor = if target.is_object() {
            target.clone()
        } else {
            json!({})
        };
        descriptor["name"] = json!(id);
        descriptor["revision"] = json!(revision(target));
        descriptor["kind"] = json!(if submodule { "submodule" } else { "module" });
        self.pending.push_back(descriptor);
        Ok(())
    }

    fn dependencies(&mut self, item: &Value) -> Result<()> {
        for (field, sub) in [
            ("submodules", true),
            ("deviations", false),
            ("imports", false),
            ("includes", true),
        ] {
            for dependency in items(&item[field]) {
                if field == "deviations" && !dependency["target"].is_null() {
                    continue;
                }
                self.enqueue(dependency, sub)?;
            }
        }
        Ok(())
    }
}

impl Models {
    pub async fn download<F, Fut>(
        self: &Arc<Self>,
        data: Value,
        inventory: Value,
        fetch: F,
        progress: impl Fn(Value) + Send + Sync + 'static,
    ) -> Result<Value, String>
    where
        F: Fn(Value) -> Fut,
        Fut: Future<Output = Result<String, String>>,
    {
        self.download_inner(data, inventory, fetch, progress)
            .await
            .map_err(|e| e.to_string())
    }

    async fn download_inner<F, Fut>(
        self: &Arc<Self>,
        data: Value,
        inventory: Value,
        fetch: F,
        progress: impl Fn(Value) + Send + Sync + 'static,
    ) -> Result<Value>
    where
        F: Fn(Value) -> Fut,
        Fut: Future<Output = Result<String, String>>,
    {
        let profile = profile_id(&data)?.to_owned();
        let id = workspace_id(&profile);
        let generation = self
            .state
            .lock()
            .await
            .generations
            .get(&id)
            .copied()
            .unwrap_or_default();
        let device = device::normalize(&inventory);
        let include = data["includeDependencies"] != false;
        let mut queue = Queue::default();
        let modules = items(&inventory["modules"]);
        let requested = items(&data["modules"]);
        for m in modules {
            queue.insert(m, device::is_submodule(m));
            for sub in items(&m["submodules"]) {
                queue.insert(sub, true);
            }
        }
        let requested: BTreeSet<_> = requested.iter().map(|v| (name(v), revision(v))).collect();
        for m in modules {
            if requested.is_empty()
                || requested.contains(&(name(m), revision(m)))
                || requested.contains(&(name(m), ""))
            {
                queue.enqueue(m, device::is_submodule(m))?;
            }
        }
        ensure!(!queue.pending.is_empty(), "没有匹配的 YANG 模型可下载");
        if include {
            for m in queue.pending.clone() {
                queue.dependencies(&m)?;
            }
        }
        tokio::fs::create_dir_all(&self.root).await?;
        let staging = TempDir::new_in(&self.root)?;
        let mut stored = Vec::new();
        let mut failed = Vec::new();
        let mut stop = Value::Null;
        let mut attempted = 0;
        while let Some(m) = queue.pending.pop_front() {
            ensure!(
                self.state
                    .lock()
                    .await
                    .generations
                    .get(&id)
                    .copied()
                    .unwrap_or_default()
                    == generation,
                "工作区已清空，下载已取消"
            );
            let total = queue.seen.len();
            progress(
                json!({"profileId":profile,"phase":"downloading","percent":10+attempted*70/total,
                "completed":attempted,"total":total,"module":name(&m),"counts":{"downloaded":stored.len(),"failed":failed.len()}}),
            );
            attempted += 1;
            let result = match fetch(m.clone()).await {
                Ok(source)
                    if !source.trim().is_empty() && source.len() <= MAX_DEVICE_SCHEMA_BYTES =>
                {
                    let version = if revision(&m).is_empty() {
                        String::new()
                    } else {
                        format!("@{}", revision(&m))
                    };
                    let path = staging.path().to_owned();
                    let file = json!({"expectedName":name(&m),"fileName":format!("{}{version}.yang",name(&m)),
                        "revision":revision(&m),"content":source});
                    tokio::task::spawn_blocking(move || Module::store(&path, &file))
                        .await?
                        .map_err(|e| e.to_string())
                }
                Ok(_) => Err("设备返回的 YANG 模型为空或超过大小限制".to_owned()),
                Err(error) => Err(error),
            };
            match result {
                Ok(module) => {
                    if include {
                        queue.dependencies(&module.metadata)?;
                        queue.dependencies(&m)?;
                    }
                    stored.push(module);
                }
                Err(message) => {
                    let text = message.to_lowercase();
                    let password = message.contains(PASSWORD_CHANGE)
                        || (text.contains("initial password") && text.contains("change"))
                        || (text.contains("初始密码")
                            && ["修改", "变更", "更改"].iter().any(|s| text.contains(s)));
                    let failure = json!({"name":name(&m),"revision":revision(&m),
                        "error":if password {"设备要求先修改初始密码，已停止后续下载，请通过 STelnet 或 Console 修改密码后重试"} else {&message},
                        "code":if password {PASSWORD_CHANGE}else{"YANG_DOWNLOAD_FAILED"}});
                    if password {
                        stop = failure.clone();
                    }
                    failed.push(failure);
                    if password {
                        break;
                    }
                }
            }
        }
        ensure!(
            !stored.is_empty(),
            "YANG 下载失败：{}",
            failed
                .first()
                .map_or("设备未返回模型内容", |d| string(&d["error"]))
        );
        let total = queue.seen.len();
        let downloaded = stored.len();
        progress(
            json!({"profileId":profile,"phase":"importing","percent":85,"completed":attempted,"total":total,
            "counts":{"downloaded":downloaded,"failed":failed.len()}}),
        );
        let state = self.state.clone().lock_owned().await;
        let directory = self.root.join(&id);
        tokio::task::spawn_blocking(move || {
            ensure!(
                state.generations.get(&id).copied().unwrap_or_default() == generation,
                "工作区已清空，下载已取消"
            );
            let mut ws = Workspace::load(&directory)?;
            if let Some(device) = device {
                ensure!(
                    ws.device["fingerprint"] == device["fingerprint"],
                    "设备模型集已变化，请重新获取设备列表后重试"
                );
            }
            fs::create_dir_all(&directory)?;
            for m in &stored {
                let filename = format!("{}.yang", m.hash);
                let target = directory.join(&filename);
                if !target.is_file() || m.source(&directory).is_err() {
                    fs::rename(staging.path().join(filename), target)?;
                }
            }
            let imported = ws.commit(&directory, &profile, stored, Vec::new())?;
            Ok(json!({
                "profileId": profile, "downloaded": downloaded, "persisted": downloaded,
                "attempted": attempted, "unattempted": total - attempted, "total": total,
                "partial": !failed.is_empty(), "stoppedEarly": !stop.is_null(),
                "stopReason": stop, "failed": failed, "imported": imported
            }))
        })
        .await?
    }
}
