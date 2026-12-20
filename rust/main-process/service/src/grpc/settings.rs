//! The form carries filenames, never authority to read local files. Private
//! material only travels on uploads and the inherited worker connection.
use anyhow::{ensure, Context, Result};
use netnexus_contracts::Error;
use netnexus_grpc::wire::{
    sensitive, DEFAULT_DEADLINE_MS, DEFAULT_HOST, DEFAULT_MAX_MESSAGE_BYTES, DEFAULT_PORT,
    DEFAULT_TARGET,
};
use netnexus_storage::Secrets;
use serde_json::{json, Value};
use std::{path::Path, sync::Mutex};

const MASK: &str = "••••••";
const MAX_PEM_BYTES: usize = 1024 * 1024;
const TLS_FIELDS: [&str; 3] = ["tlsCa", "tlsKey", "tlsCert"];

pub(super) struct Settings {
    storage: Secrets,
    lock: Mutex<()>,
}

fn defaults(server: bool) -> Value {
    if server {
        json!({"revision":0,"host":DEFAULT_HOST,"port":DEFAULT_PORT,"services":[],"decodeRules":[],"unaryReplyTemplates":{},
            "tlsEnabled":false,"tlsCertPath":"","tlsCaPath":"","tlsKeyPath":"","tlsRequireClientCert":false,
            "maxMessageBytes":DEFAULT_MAX_MESSAGE_BYTES})
    } else {
        json!({"revision":0,"target":DEFAULT_TARGET,"tlsEnabled":false,"tlsCaPath":"","tlsCertPath":"",
            "tlsKeyPath":"","tlsServerName":"","metadata":[],"timeoutMs":DEFAULT_DEADLINE_MS,"method":"","requestTexts":{}})
    }
}

fn public(mut config: Value) -> Value {
    for field in TLS_FIELDS {
        config
            .as_object_mut()
            .unwrap()
            .remove(&format!("{field}Pem"));
    }
    if let Some(headers) = config["metadata"].as_array_mut() {
        for header in headers {
            if sensitive(header["key"].as_str().unwrap_or_default()) && header["value"] != "" {
                header["value"] = json!(MASK);
            }
        }
    }
    config
}

fn metadata(config: &mut Value, prev: &Value) -> Result<()> {
    let same_target = [
        "target",
        "tlsEnabled",
        "tlsServerName",
        "tlsCaPath",
        "tlsCaPem",
    ]
    .iter()
    .all(|key| config[*key] == prev[*key]);
    let headers = config["metadata"]
        .as_array_mut()
        .context("metadata 须为列表")?;
    let mut old = prev["metadata"].as_array().cloned().unwrap_or_default();
    for header in headers {
        let name = header["key"].as_str().context("metadata 缺少名称")?;
        let value = header["value"].as_str().context("metadata 缺少值")?;
        if !sensitive(name) {
            continue;
        }
        let prior = old
            .iter()
            .position(|h| h["key"] == name)
            .map(|index| old.remove(index));
        if value == MASK {
            ensure!(
                same_target,
                "目标或 TLS 配置已改变，请重新填写敏感 metadata"
            );
            header["value"] = prior.context("请重新填写敏感 metadata")?["value"].take();
        }
    }
    Ok(())
}

impl Settings {
    pub(super) fn new(directory: &Path) -> Self {
        Self {
            storage: Secrets::new(directory),
            lock: Mutex::new(()),
        }
    }

    pub(super) fn resolve(&self, op: &str, mut input: Value) -> Result<Value> {
        let _guard = self.lock.lock().unwrap();
        let server = matches!(op, "getServerConfig" | "saveServerConfig" | "startServer");
        let save = matches!(op, "saveServerConfig" | "saveClientConfig");
        let previous = self
            .storage
            .load_grpc(server)?
            .unwrap_or_else(|| defaults(server));
        if matches!(op, "getServerConfig" | "getClientConfig") {
            return Ok(public(previous));
        }
        let revision = previous["revision"].as_u64().context("配置版本号无效")?;
        if (save || input.get("revision").is_some()) && input["revision"].as_u64() != Some(revision)
        {
            return Err(Error::StaleRevision.into());
        }
        // A one-shot request without a saved revision must supply its own credentials.
        let base = if save || input.get("revision").is_some() {
            previous
        } else {
            defaults(server)
        };
        let mut config = base.clone();
        for (key, value) in input.as_object_mut().context("配置无效")? {
            if !save || (config.get(key).is_some() && !key.ends_with("Pem")) {
                config[key] = value.take();
            }
        }
        for field in TLS_FIELDS {
            let path = format!("{field}Path");
            let pem = format!("{field}Pem");
            if let Some(upload) = input.get_mut(&pem) {
                if save {
                    config[&pem] = upload.take();
                }
                let bytes = config[&pem].as_str().context("TLS 文件内容无效")?.len();
                ensure!((1..=MAX_PEM_BYTES).contains(&bytes), "TLS 文件大小无效");
            } else if config[&path] != base[&path] {
                ensure!(config[&path] == "", "请重新选择 TLS 文件");
                config.as_object_mut().unwrap().remove(&pem);
            }
        }
        if !server {
            metadata(&mut config, &base)?
        }
        if save {
            config["revision"] = json!(revision.checked_add(1).context("配置版本号溢出")?);
            self.storage.save_grpc(server, &config)?;
            return Ok(public(config));
        }
        config.as_object_mut().unwrap().remove("requestTexts");
        Ok(config)
    }
}
