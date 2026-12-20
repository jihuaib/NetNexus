//! One async-snmp client per manager operation. Destination and credentials
//! always come from the launch snapshot, never from the individual request.
use crate::{
    config::{number, Launch},
    enrich::{self, MAX_RESULT_BYTES},
    mib::Mib,
};
use async_snmp::{Auth, Client, Error, Oid, Retry, VarBind, Version};
use netnexus_snmp_codec as codec;
use serde_json::{json, Value};
use std::{net::SocketAddr, time::Duration};
use tokio::{net::lookup_host, time::timeout};

const MAX_INSTANCE_ROWS: usize = 500;
const MAX_WALK_ROWS: usize = 1000;
const DEFAULT_WALK_ROWS: usize = 100;
const DEFAULT_BULK_REPETITIONS: u32 = 20;
const MAX_BULK_REPETITIONS: u32 = 50;
const BULK_NON_REPEATERS: u32 = 0;

pub enum Query {
    Get,
    Next,
    Set,
    Walk,
    Instances,
}

impl Query {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "sendGetRequest" => Some(Self::Get),
            "sendGetNextRequest" => Some(Self::Next),
            "sendSetRequest" => Some(Self::Set),
            "sendWalkRequest" => Some(Self::Walk),
            "listOidInstances" => Some(Self::Instances),
            _ => None,
        }
    }

    fn action(&self) -> &'static str {
        match self {
            Self::Get => "发送 SNMP GET",
            Self::Next => "发送 SNMP GET-NEXT",
            Self::Set => "发送 SNMP SET",
            Self::Walk => "发送 SNMP WALK",
            Self::Instances => "枚举 SNMP 实例",
        }
    }

    pub async fn run(
        &self,
        launch: &Launch,
        mib: &Mib,
        loopback: bool,
        input: &Value,
    ) -> Result<Value, String> {
        let request = input
            .get("request")
            .filter(|r| r.is_object())
            .unwrap_or(input);
        self.execute(launch, mib, loopback, request)
            .await
            .map_err(|error| format!("{}失败: {error}", self.action()))
    }

    async fn execute(
        &self,
        launch: &Launch,
        mib: &Mib,
        loopback: bool,
        request: &Value,
    ) -> Result<Value, String> {
        let version = launch.query_version()?;
        let settings = &launch.settings;
        let oid = request["oid"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .trim_end_matches('.');
        if oid.is_empty() {
            return Err("请输入 OID".into());
        }
        let oid = Oid::parse(oid).map_err(|_| "OID 格式错误")?;
        oid.validate_for_wire().map_err(|_| "OID 数值超出范围")?;
        let client = connect(launch, version, request, loopback).await?;
        let mut result = json!({
            "targetHost":settings.target,
            "targetPort":settings.query_port,
            "version":version,
        });
        let response = match self {
            Self::Get => client.get(&oid).await,
            Self::Next => client.get_next(&oid).await,
            Self::Set => {
                let kind = request["type"].as_str().ok_or("请输入 SET 类型")?;
                let value = match &request["value"] {
                    Value::String(text) if !text.is_empty() => text.clone(),
                    Value::Number(number) => number.to_string(),
                    _ => return Err("请输入 SET 值".into()),
                };
                let value = codec::set_value(kind, &value).map_err(|e| e.to_string())?;
                client.set(&oid, value).await
            }
            Self::Walk | Self::Instances => {
                let max_rows = if matches!(self, Self::Instances) {
                    MAX_INSTANCE_ROWS
                } else {
                    MAX_WALK_ROWS
                };
                let limit = number(&request["limit"], DEFAULT_WALK_ROWS, "行数限制")?;
                let limit = if limit == 0 {
                    DEFAULT_WALK_ROWS
                } else {
                    limit.min(max_rows)
                };
                let repetitions = number(
                    &request["maxRepetitions"],
                    DEFAULT_BULK_REPETITIONS,
                    "重复次数",
                )?;
                let repetitions = if repetitions == 0 {
                    DEFAULT_BULK_REPETITIONS
                } else {
                    repetitions.min(MAX_BULK_REPETITIONS)
                };
                let (rows, reason) = walk(&client, mib, &oid, limit, repetitions).await?;
                result["baseOid"] = json!(oid.to_string());
                result["limit"] = json!(limit);
                result["maxRepetitions"] = json!(repetitions);
                result["limitReached"] = json!(rows.len() >= limit);
                result["stoppedBy"] = json!(reason);
                result["rows"] = Value::Array(rows);
                return Ok(result);
            }
        }
        .map_err(|e| failure(&e))?;
        let binding = response.single().ok_or("SNMP 响应变量绑定与请求不符")?;
        if let Some(error) = exception(binding) {
            return Err(error);
        }
        result["varbinds"] = Value::Array(vec![format_binding(mib, binding)?]);
        Ok(result)
    }
}

fn exception(binding: &VarBind) -> Option<String> {
    if !binding.value.is_exception() {
        return None;
    }
    Some(format!("{:?}: {}", binding.value, binding.oid))
}

fn format_binding(mib: &Mib, binding: &VarBind) -> Result<Value, String> {
    let mut result = codec::binding(binding).map_err(|e| e.to_string())?;
    enrich::varbind(mib, &mut result, true);
    Ok(result)
}

fn failure(error: &Error) -> String {
    // Avoid formatting full protocol errors. Some variants retain response metadata.
    match error.exchange_source() {
        Error::Timeout { .. } | Error::ConstructionTimeout { .. } => "SNMP 查询超时".into(),
        Error::Snmp { status, index, .. } => format!("设备返回 {status}，变量索引 {index}"),
        Error::Network { source, .. } => format!("SNMP 网络错误: {source}"),
        Error::Auth { .. } => "SNMP 认证失败".into(),
        Error::OutboundMessageTooLarge { .. } => "SNMP 请求过大".into(),
        _ => format!("SNMP 请求失败 ({:?})", error.kind()),
    }
}

async fn connect(
    launch: &Launch,
    version: &str,
    request: &Value,
    loopback: bool,
) -> Result<Client, String> {
    let policy = launch.settings.retry.with_overrides(request)?;
    let host = launch.settings.target.trim_matches(['[', ']']);
    // Resolve once and pass the checked address to async-snmp. In loopback
    // mode a DNS alias must not redirect the query to a different interface.
    let targets = timeout(
        policy.timeout,
        lookup_host((host, launch.settings.query_port)),
    )
    .await
    .map_err(|_| "解析 SNMP 目标地址超时")?
    .map_err(|_| "无法解析 SNMP 目标地址")?;
    let address = targets
        .filter(|addr| !loopback || addr.ip().to_canonical().is_loopback())
        .min_by_key(SocketAddr::is_ipv6)
        .ok_or("没有可用的 SNMP 目标地址")?;
    let auth = if version == "v1" {
        Auth::v1(launch.community.to_string())
    } else {
        Auth::v2c(launch.community.to_string())
    };
    let retry = Retry::fixed(policy.retries, Duration::ZERO).map_err(|_| "SNMP 重试次数无效")?;
    Client::builder(address, auth)
        .strict_source(true)
        .construction_timeout(policy.timeout)
        .request_timeout(policy.timeout)
        .retry(retry)
        .connect()
        .await
        .map_err(|e| failure(&e))
}

// The UI needs the exact stop reason and forbids reading ahead once the
// requested number of rows has been returned. Bound every GETBULK accordingly.
async fn walk(
    client: &Client,
    mib: &Mib,
    base: &Oid,
    limit: usize,
    repetitions: u32,
) -> Result<(Vec<Value>, String), String> {
    let mut rows = Vec::new();
    let mut cursor = base.clone();
    let mut remaining = MAX_RESULT_BYTES;
    while rows.len() < limit {
        let bindings = if client.version() == Version::V2c {
            let count = repetitions.min((limit - rows.len()) as u32);
            client
                .get_bulk(std::slice::from_ref(&cursor), BULK_NON_REPEATERS, count)
                .await
                .map_err(|e| failure(&e))?
                .varbinds
        } else {
            client
                .get_next(&cursor)
                .await
                .map_err(|e| failure(&e))?
                .varbinds
        };
        if bindings.is_empty() {
            return Ok((rows, "emptyResponse".into()));
        }
        for binding in bindings {
            if let Some(error) = exception(&binding) {
                return Ok((rows, error));
            }
            let Some(instance) = binding.oid.strip_prefix(base) else {
                return Ok((rows, "endOfSubtree".into()));
            };
            if binding.oid <= cursor {
                return Ok((rows, "nonIncreasingOid".into()));
            }
            let mut row = format_binding(mib, &binding)?;
            cursor = binding.oid;
            row["instance"] = json!(instance.to_string());
            remaining = remaining
                .checked_sub(row.to_string().len())
                .ok_or("SNMP 查询结果过大，请减小行数限制")?;
            rows.push(row);
            if rows.len() == limit {
                break;
            }
        }
    }
    Ok((rows, "limit".into()))
}
