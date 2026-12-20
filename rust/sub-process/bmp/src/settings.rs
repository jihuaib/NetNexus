//! BMP configuration is available without opening the collector's route catalog.
use crate::number;
use anyhow::{anyhow, ensure, Result};
use netnexus_bmp_codec::{tlv_type, DEFAULT_PORT};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub(crate) const DEFAULT_THREADS: u64 = 4;
const MAX_THREADS: u64 = 16;
const MIN_REFRESH_MS: u64 = 60 * 1_000;
pub(crate) const DEFAULT_REFRESH_MS: u64 = 30 * MIN_REFRESH_MS;
const MAX_REFRESH_MS: u64 = 24 * 60 * MIN_REFRESH_MS;
const DRAFT_19: u64 = 19;
pub(crate) const DRAFT_20: u64 = 20;
const MAX_TLV_TYPE: u64 = 0x3fff;
const MAX_TEMPLATE_BYTES: usize = 1_024;
const MAX_AUTH_PROFILES: usize = 32;
const MAX_PROFILE_ID_BYTES: usize = 256;
pub(crate) const INSTANCE_PLACEHOLDER: &str = "{instance}";

#[derive(Clone)]
pub struct BmpSettings {
    pub(crate) directory: PathBuf,
    config: Arc<Mutex<Value>>,
}

impl BmpSettings {
    pub fn new(directory: &Path) -> Result<Self> {
        let directory = directory.join("bmp");
        fs::create_dir_all(&directory)?;
        let path = directory.join("config.json");
        let config = if path.try_exists()? {
            serde_json::from_slice(&fs::read(path)?)?
        } else {
            json!({})
        };
        Ok(Self {
            directory,
            config: Arc::new(Mutex::new(normalize(&config)?)),
        })
    }

    pub fn get(&self) -> Value {
        self.config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn save(&self, config: &Value) -> Result<Value> {
        let config = normalize(config)?;
        let mut current = self.config.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = self.directory.join("config.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&config)?)?;
        fs::rename(tmp, self.directory.join("config.json"))?;
        *current = config.clone();
        Ok(config)
    }
}

pub(crate) fn normalize(config: &Value) -> Result<Value> {
    ensure!(config.is_object(), "无效的 BMP 配置");
    let integer = |key: &str, default: u64, min: u64, max: u64| {
        if config.get(key).is_none() {
            return Ok(default);
        }
        number(&config[key])
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(|| anyhow!("BMP 配置项 {key} 超出范围"))
    };
    let refresh_ms = integer(
        "persistenceRefreshTimeoutMs",
        DEFAULT_REFRESH_MS,
        0,
        MAX_REFRESH_MS,
    )?
    .max(MIN_REFRESH_MS);
    let port = integer("port", DEFAULT_PORT.into(), 1, u16::MAX.into())?;
    let threads = integer("threadCount", DEFAULT_THREADS, 1, MAX_THREADS)?;
    let draft = integer("bmpV4TlvDraft", DRAFT_20, DRAFT_19, DRAFT_20)?;
    let marking = integer(
        "pathMarkingTlvType",
        if draft == DRAFT_20 {
            tlv_type::PATH_MARKING.into()
        } else {
            tlv_type::LEGACY_PATH_MARKING.into()
        },
        1,
        MAX_TLV_TYPE,
    )?;
    let source_type = integer("sourceInstanceTlvType", 0, 0, u16::MAX.into())?;
    let template = config["sourceInstanceTemplate"].as_str().unwrap_or("h3c");
    let custom = config["sourceInstanceCustomTemplate"]
        .as_str()
        .unwrap_or("bgp instance name:{instance}");
    ensure!(
        matches!(template, "fullValue" | "h3c" | "custom")
            && custom.len() <= MAX_TEMPLATE_BYTES
            && (template != "custom"
                || custom.matches(INSTANCE_PLACEHOLDER).count() == 1
                    && !custom.chars().any(char::is_control)),
        "无效的 BMP 实例模板"
    );
    let mode = if let Some(value) = config.get("authType") {
        value.as_str().unwrap_or("")
    } else {
        "none"
    };
    ensure!(
        matches!(mode, "none" | "tcp-ao" | "tcp-md5"),
        "无效的 BMP 认证方式"
    );
    let ids = |name: &str, active: bool| -> Result<Vec<String>> {
        if !active {
            return Ok(Vec::new());
        }
        let values = config[name]
            .as_array()
            .filter(|a| (1..=MAX_AUTH_PROFILES).contains(&a.len()))
            .ok_or_else(|| anyhow!("请选择 1-{MAX_AUTH_PROFILES} 个 TCP 认证配置"))?;
        let mut result = Vec::new();
        for value in values {
            let id = value.as_str().unwrap_or("").trim().to_owned();
            ensure!(
                !id.is_empty() && id.len() <= MAX_PROFILE_ID_BYTES && !result.contains(&id),
                "TCP 认证配置标识无效或重复"
            );
            result.push(id);
        }
        Ok(result)
    };
    let ao = ids("tcpAoProfileIds", mode == "tcp-ao")?;
    let md5 = ids("tcpMd5ProfileIds", mode == "tcp-md5")?;
    Ok(
        json!({"port":port.to_string(),"threadCount":threads,"bmpV4TlvDraft":draft,
        "persistenceRefreshTimeoutMs":refresh_ms,"pathMarkingTlvType":marking,"sourceInstanceTemplate":template,"sourceInstanceTlvType":source_type,
        "sourceInstanceCustomTemplate":custom,"persistenceEnabled":true,"authType":mode,"tcpAoProfileIds":ao,"tcpMd5ProfileIds":md5}),
    )
}
