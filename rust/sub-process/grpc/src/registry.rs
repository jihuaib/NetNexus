//! Runtime .proto descriptors shared by the client, server and protocol browser.
//! A successful compilation yields one immutable registry. An in-flight stream
//! can retain it even after a new workspace has been published.
mod catalog;
mod compile;
mod decode;
mod encode;

use anyhow::{anyhow, ensure, Result};
use prost::Message;
use prost_reflect::{DescriptorPool, MessageDescriptor, MethodDescriptor};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};

pub use compile::{builtin_source, CompileError};

const SNAPSHOT_VERSION: u32 = 1;

// Preserve SourceCodeInfo and custom options in the serialized descriptor set.
// The catalog and tree are derived, never trusted from a cache document.
#[derive(Clone, Message)]
struct Snapshot {
    #[prost(uint32, tag = "1")]
    version: u32,
    #[prost(bytes, tag = "2")]
    descriptors: Vec<u8>,
    #[prost(string, repeated, tag = "3")]
    requested_files: Vec<String>,
    #[prost(string, repeated, tag = "4")]
    include_dirs: Vec<String>,
    #[prost(string, repeated, tag = "5")]
    builtins: Vec<String>,
    #[prost(string, tag = "6")]
    compiled_at: String,
}

#[derive(Debug, Clone)]
pub struct Registry {
    pool: DescriptorPool,
    meta: Arc<Snapshot>,
    catalog: Arc<Value>,
    telemetry: Arc<[MessageDescriptor]>,
    presence: Arc<OnceLock<Result<DescriptorPool, prost_reflect::DescriptorError>>>,
    tree: Arc<OnceLock<catalog::Tree>>,
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub(crate) fn method_kind(method: &MethodDescriptor) -> &'static str {
    match (method.is_client_streaming(), method.is_server_streaming()) {
        (true, true) => "bidi-stream",
        (false, true) => "server-stream",
        (true, false) => "client-stream",
        (false, false) => "unary",
    }
}

pub(crate) fn method_path(method: &MethodDescriptor) -> String {
    format!("/{}/{}", method.parent_service().full_name(), method.name())
}

impl Registry {
    fn from_parts(pool: DescriptorPool, mut meta: Snapshot) -> Self {
        meta.descriptors = Vec::new();
        Self {
            catalog: Arc::new(catalog::describe(&pool, &meta)),
            meta: Arc::new(meta),
            telemetry: pool
                .all_messages()
                .filter(|m| m.name() == "Telemetry")
                .collect(),
            presence: Arc::default(),
            pool,
            tree: Arc::default(),
        }
    }

    pub fn snapshot(&self) -> Vec<u8> {
        Snapshot {
            version: SNAPSHOT_VERSION,
            descriptors: self.pool.encode_to_vec(),
            ..self.meta.as_ref().clone()
        }
        .encode_to_vec()
    }

    pub fn restore(bytes: &[u8]) -> Result<Self> {
        let snapshot = Snapshot::decode(bytes)?;
        ensure!(
            snapshot.version == SNAPSHOT_VERSION && !snapshot.requested_files.is_empty(),
            "proto 缓存版本无效"
        );
        let pool = DescriptorPool::decode(snapshot.descriptors.as_slice())?;
        ensure!(
            snapshot
                .requested_files
                .iter()
                .all(|name| pool.get_file_by_name(name).is_some()),
            "proto 缓存缺少源文件"
        );
        Ok(Self::from_parts(pool, snapshot))
    }

    pub fn pool(&self) -> &DescriptorPool {
        &self.pool
    }

    pub fn catalog(&self) -> &Value {
        &self.catalog
    }

    pub fn status(&self, cache_hit: bool) -> Value {
        let mut result = json!({"compiled":true,"cacheHit":cache_hit});
        for field in [
            "requestedFiles",
            "includeDirs",
            "files",
            "packages",
            "services",
            "summary",
            "compiledAt",
        ] {
            result[field] = self.catalog[field].clone();
        }
        result
    }

    pub fn method(&self, name: &str) -> Result<MethodDescriptor> {
        let name = name.trim_start_matches(['.', '/']);
        let (service, method) = name
            .rsplit_once('/')
            .or_else(|| name.rsplit_once('.'))
            .ok_or_else(|| anyhow!("方法名格式错误: {name}"))?;
        self.pool
            .get_service_by_name(service)
            .ok_or_else(|| anyhow!("服务不存在: {service}"))?
            .methods()
            .find(|desc| desc.name() == method)
            .ok_or_else(|| anyhow!("方法不存在: {name}"))
    }

    fn message(&self, name: &str) -> Result<MessageDescriptor> {
        self.pool
            .get_message_by_name(name.trim_start_matches('.'))
            .ok_or_else(|| anyhow!("消息类型不存在: {name}"))
    }
}
