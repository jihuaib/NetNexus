use async_snmp::MAX_RETRIES;
use netnexus_snmp_codec as codec;
use serde_json::Value;
use std::{str::FromStr, time::Duration};
use zeroize::Zeroizing;

const DEFAULT_PORT: u16 = 162;
const DEFAULT_QUERY_PORT: u16 = 10161;
const DEFAULT_TARGET: &str = "127.0.0.1";
const DEFAULT_HISTORY: usize = 1000;
const DEFAULT_TIMEOUT_MS: u64 = 5000;
const MAX_TIMEOUT_MS: u64 = 120_000;
pub const MAX_HISTORY: usize = 100_000;

/// The Vue form sends port fields as strings. Do not turn malformed values
/// into defaults, especially for a destination port or a listener address.
pub fn number<T: FromStr>(value: &Value, default: T, label: &str) -> Result<T, String> {
    match value {
        Value::Null => return Ok(default),
        Value::String(text) => text.trim().parse(),
        Value::Number(n) => n.to_string().parse(),
        _ => return Err(format!("{label}必须是整数")),
    }
    .map_err(|_| format!("{label}必须是有效的整数"))
}

fn port(value: &Value, default: u16, label: &str) -> Result<u16, String> {
    let value = number(value, default, label)?;
    if value == 0 {
        return Err(format!("{label}必须在 1 到 {} 之间", u16::MAX));
    }
    Ok(value)
}

#[derive(Clone, Copy)]
pub struct TrapOptions {
    pub port: u16,
    pub history_limit: usize,
}

impl Default for TrapOptions {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            history_limit: DEFAULT_HISTORY,
        }
    }
}

impl TrapOptions {
    // Runtime target and credentials cannot be overridden by the Trap control.
    pub fn with_overrides(self, input: &Value) -> Result<Self, String> {
        let history_limit = number(
            &input["maxTrapHistory"],
            self.history_limit,
            "Trap 历史上限",
        )?;
        Ok(Self {
            port: port(&input["port"], self.port, "Trap 端口")?,
            history_limit: if history_limit == 0 {
                DEFAULT_HISTORY
            } else {
                history_limit.min(MAX_HISTORY)
            },
        })
    }
}

#[derive(Clone, Copy)]
pub struct RetryPolicy {
    pub timeout: Duration,
    pub retries: u32,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            timeout: Duration::from_millis(DEFAULT_TIMEOUT_MS),
            retries: 0,
        }
    }
}

impl RetryPolicy {
    pub fn with_overrides(self, input: &Value) -> Result<Self, String> {
        let timeout = number(
            &input["timeout"],
            self.timeout.as_millis() as u64,
            "查询超时",
        )?;
        let retries = number(&input["retries"], self.retries, "查询重试次数")?;
        if timeout > MAX_TIMEOUT_MS || retries > MAX_RETRIES {
            return Err(format!(
                "查询超时不得超过 {MAX_TIMEOUT_MS} 毫秒，重试次数不得超过 {MAX_RETRIES}"
            ));
        }
        Ok(Self {
            timeout: if timeout == 0 {
                self.timeout
            } else {
                Duration::from_millis(timeout)
            },
            retries,
        })
    }
}

pub struct Settings {
    pub target: String,
    pub query_port: u16,
    pub versions: Vec<String>,
    pub trap: TrapOptions,
    pub retry: RetryPolicy,
}

// Private launch snapshot, never serialized to a status, query result or event.
pub struct Launch {
    pub settings: Settings,
    pub community: Zeroizing<String>,
}

impl Launch {
    pub fn parse(input: &Value) -> Result<Self, String> {
        if !input.is_object() {
            return Err("SNMP 配置必须为对象".into());
        }
        codec::validate(input).map_err(|e| e.to_string())?;
        let target = match &input["targetHost"] {
            Value::Null => DEFAULT_TARGET,
            Value::String(host) if !host.trim().is_empty() => host.trim(),
            _ => return Err("请输入目标地址".into()),
        };
        let versions: Vec<String> = match &input["supportedVersions"] {
            Value::Null => Vec::new(),
            Value::Array(versions) => versions
                .iter()
                .map(|v| match v.as_str() {
                    Some(version @ ("v1" | "v2c" | "v3")) => Ok(version.to_owned()),
                    _ => Err("SNMP 版本无效"),
                })
                .collect::<Result<_, _>>()?,
            _ => return Err("SNMP 版本列表无效".into()),
        };
        let versions = if versions.is_empty() {
            vec!["v2c".to_owned()]
        } else {
            versions
        };
        let settings = Settings {
            target: target.to_owned(),
            query_port: port(&input["queryPort"], DEFAULT_QUERY_PORT, "SNMP 查询端口")?,
            versions,
            trap: TrapOptions::default().with_overrides(input)?,
            retry: RetryPolicy::default().with_overrides(input)?,
        };
        let community = input["community"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(codec::DEFAULT_COMMUNITY);
        Ok(Self {
            settings,
            community: Zeroizing::new(community.to_owned()),
        })
    }

    pub fn query_version(&self) -> Result<&'static str, String> {
        // Match Electron's preference when normalizing older multi-version profiles.
        for version in ["v2c", "v1"] {
            if self.settings.versions.iter().any(|v| v == version) {
                return Ok(version);
            }
        }
        Err("当前查询暂支持 SNMPv1/v2c，请在 SNMP 配置中启用 SNMPv1 或 SNMPv2c".into())
    }
}
