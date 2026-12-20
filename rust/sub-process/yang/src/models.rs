//! Per-profile YANG workspaces. On-disk descriptors contain only the model
//! inventory and effective roots. The complete index stays in the worker.
mod compile;
mod device;
mod download;
mod inputs;
mod repository;
mod validation;

use anyhow::{bail, ensure, Result};
use netnexus_yang_native as native;
use repository::Workspace;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Mutex;

const MAX_PROFILE_ID_BYTES: usize = 1024;
const SCHEMA_ROOT: &str = "yang-schema-root";

#[derive(Default)]
struct State {
    // An in-flight download must not repopulate a workspace after deletion.
    generations: HashMap<String, u64>,
    tree: Option<(TreeKey, Value)>,
    recent_compile: Option<TreeKey>,
}

// A shared disk cache is addressed by the input digest. A lazy request
// must also prove that this profile owns the currently active compilation.
#[derive(Clone, PartialEq)]
struct TreeKey {
    workspace: PathBuf,
    compile_id: String,
}

impl TreeKey {
    fn new(directory: &Path, compile_id: &str) -> Self {
        Self {
            workspace: directory.to_owned(),
            compile_id: compile_id.to_owned(),
        }
    }
}

pub struct Models {
    root: PathBuf,
    state: Arc<Mutex<State>>,
    instance: uuid::Uuid,
}

fn digest(data: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(data))
}

fn string(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn profile_id(data: &Value) -> Result<&str> {
    let profile = string(&data["profileId"]);
    ensure!(
        !profile.trim().is_empty()
            && profile.len() <= MAX_PROFILE_ID_BYTES
            && !profile.chars().any(char::is_control),
        "缺少有效的 NETCONF Profile ID"
    );
    Ok(profile)
}

fn workspace_id(profile: &str) -> String {
    format!("profile-{}", digest(profile))
}

impl Models {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root: root.join("yang"),
            state: Arc::default(),
            instance: uuid::Uuid::new_v4(),
        }
    }

    pub async fn operation(
        self: &Arc<Self>,
        op: &str,
        data: Value,
        progress: impl Fn(Value) + Send + 'static,
    ) -> Result<Value, String> {
        let models = self.clone();
        let op = op.to_owned();
        // Queue on the async side. Never block SSH or WebSocket I/O on
        // disk access, native parsing, or a previous compilation.
        let mut state = models.state.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || models.perform(&mut state, &op, data, &progress))
            .await
            .map_err(|error| format!("YANG 后台任务异常: {error}"))?
            .map_err(|error| error.to_string())
    }

    fn perform(
        &self,
        state: &mut State,
        op: &str,
        data: Value,
        progress: &dyn Fn(Value),
    ) -> Result<Value> {
        if op == "getCompilerStatus" {
            return Ok(native::status());
        }
        let profile = profile_id(&data)?;
        let id = workspace_id(profile);
        let directory = self.root.join(&id);
        let report = |mut frame: Value| {
            frame["profileId"] = json!(profile);
            progress(frame)
        };
        if matches!(op, "clearWorkspace" | "deleteProfileWorkspace") {
            // Clearing local files must not discard the connected device's
            // advertised revisions. A new download may reuse that inventory.
            let mut empty = Workspace::default();
            if op == "clearWorkspace" {
                empty.device = Workspace::load(&directory)?.device;
            }
            match fs::remove_dir_all(&directory) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.into()),
                _ => {}
            }
            *state.generations.entry(id.clone()).or_default() += 1;
            state.tree = None;
            state.recent_compile = None;
            if !empty.device.is_null() {
                empty.save(&directory)?;
            }
            return Ok(if op == "deleteProfileWorkspace" {
                json!(true)
            } else {
                empty.view(profile)
            });
        }
        let schema_query = matches!(op, "getSchemaNode" | "getSchemaChildren" | "getSchemaRoots");
        let requested = string(&data["compileId"]);
        // All mutations which can supersede the active tree invalidate this
        // entry. Lazy expansion should not parse a large manifest per node.
        if schema_query && !requested.is_empty() {
            if let Some((key, tree)) = &state.tree {
                if key.workspace == directory && key.compile_id == requested {
                    return Ok(schema_query_result(tree, op, &data));
                }
            }
        }
        let mut ws = Workspace::load(&directory)?;
        match op {
            "updateDeviceModels" => {
                if ws.update_device(&data["inventory"]) {
                    ws.save(&directory)?;
                    state.tree = None;
                }
                Ok(ws.device)
            }
            "listModules" => Ok(Value::Array(ws.list(&data))),
            "getWorkspace" => {
                let mut view = ws.view(profile);
                if data["restoreSchema"] == false {
                    view["schemaTree"] = Value::Null;
                } else if ws.compilation["schemaAvailable"] == true {
                    let key = TreeKey::new(&directory, string(&ws.compilation["compileId"]));
                    let restored = state.recent_compile.as_ref() != Some(&key);
                    match state.schema(&directory, &ws) {
                        Ok(_) if restored => view["summary"]["cacheHit"] = json!(true),
                        Err(err) => {
                            view["schemaTree"] = Value::Null;
                            view["restoreError"] = json!(err.to_string());
                        }
                        _ => {}
                    }
                }
                Ok(view)
            }
            "getModuleSource" => ws.module_source(&directory, &data),
            "importFiles" | "importDirectory" | "importContents" => {
                let files = data.get("files").unwrap_or(&data["contents"]);
                // A directory may arrive over several HTTP requests. Only
                // continue while the worker and workspace are unchanged.
                let revision = state.generations.get(&id).copied().unwrap_or_default();
                let generation = format!("{}:{id}:{revision}", self.instance);
                if let Some(previous) = data["workspaceGeneration"].as_str() {
                    ensure!(
                        previous == generation,
                        "YANG 工作区已清空或更换，请重新选择文件"
                    );
                }
                let mut result = ws.import(&directory, profile, items(files), &report)?;
                result["workspaceGeneration"] = json!(generation);
                Ok(result)
            }
            "compile" => {
                let (result, tree) = ws.compile(&directory, &data, &report)?;
                if let Some(tree) = tree {
                    let key = TreeKey::new(&directory, string(&ws.compilation["compileId"]));
                    state.recent_compile = Some(key.clone());
                    state.tree = Some((key, tree));
                } else if ws.compilation["schemaAvailable"] != true {
                    state.tree = None;
                }
                Ok(result)
            }
            "getDiagnostics" | "getSchemaRoots" | "getSchemaChildren" | "getSchemaNode"
            | "validateRpc" => {
                let current = string(&ws.compilation["compileId"]);
                ensure!(
                    requested.is_empty() || requested == current,
                    "指定的 YANG 编译上下文已失效"
                );
                if op == "getDiagnostics" {
                    return Ok(ws.diagnostics().to_vec().into());
                }
                ensure!(
                    ws.compilation["schemaAvailable"] == true,
                    "当前工作区尚未编译"
                );
                if op == "validateRpc" {
                    return ws.validate_rpc(&directory, string(&data["rpc"]));
                }
                Ok(schema_query_result(
                    state.schema(&directory, &ws)?,
                    op,
                    &data,
                ))
            }
            _ => bail!("不支持的 YANG 操作: {op}"),
        }
    }
}

fn schema_query_result(tree: &Value, op: &str, data: &Value) -> Value {
    let node_id = string(&data["nodeId"]);
    if op == "getSchemaNode" {
        return tree["nodes"][node_id].clone();
    }
    let parent = if op == "getSchemaRoots" {
        SCHEMA_ROOT
    } else {
        data["parentId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .unwrap_or(node_id)
    };
    let key = if parent.is_empty() {
        SCHEMA_ROOT
    } else {
        parent
    };
    items(&tree["childIndex"][key])
        .iter()
        .map(|child| tree["nodes"][string(child)].clone())
        .collect()
}

impl State {
    fn schema(&mut self, directory: &Path, ws: &Workspace) -> Result<&Value> {
        let compile_id = string(&ws.compilation["compileId"]);
        let key = TreeKey::new(directory, compile_id);
        if !matches!(&self.tree, Some((current, _)) if *current == key) {
            let tree =
                ws.restore_tree(directory, &repository::schema_path(directory, compile_id)?)?;
            self.tree = Some((key, tree));
        }
        Ok(&self.tree.as_ref().unwrap().1)
    }
}
