//! The public settings include legacy enabled and host fields. Neither supplied
//! host nor CLI port can change the local-only endpoint.
use crate::HOST;
use netnexus_core::Error;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const DEFAULT_HTTP_PORT: u16 = 18080;
const DEFAULT_PAGE_LIMIT: usize = 1000;
const CLI_PORT: u16 = 3788;
const DEFAULT_CLI_SESSIONS: usize = 5;
const MAX_PAGE_LIMIT: usize = 10000;
const MAX_CLI_SESSIONS: usize = 100;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    #[default]
    None,
    Http,
    Cli,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Settings {
    pub mode: Mode,
    pub enabled: bool,
    pub host: &'static str,
    pub port: u16,
    pub max_page_size: usize,
    pub cli_host: &'static str,
    pub cli_port: u16,
    pub cli_max_sessions: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: Mode::None,
            enabled: false,
            host: HOST,
            port: DEFAULT_HTTP_PORT,
            max_page_size: DEFAULT_PAGE_LIMIT,
            cli_host: HOST,
            cli_port: CLI_PORT,
            cli_max_sessions: DEFAULT_CLI_SESSIONS,
        }
    }
}

impl Settings {
    pub fn listen_port(self) -> Option<u16> {
        match self.mode {
            Mode::None => None,
            Mode::Http => Some(self.port),
            Mode::Cli => Some(self.cli_port),
        }
    }
}

impl<'de> Deserialize<'de> for Settings {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::try_from(Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

impl TryFrom<Value> for Settings {
    type Error = Error;

    fn try_from(input: Value) -> Result<Self, Error> {
        if !input.is_object() {
            return Err(Error::Invalid("接入设置必须是对象".into()));
        }
        let mut next = Self::default();
        next.mode = match input["mode"].as_str().map(str::trim) {
            Some("cli") => Mode::Cli,
            Some("http") => Mode::Http,
            Some("none") => Mode::None,
            None if input["mode"].is_null() && input["enabled"] == true => Mode::Http,
            None if input["mode"].is_null() && input["enabled"] == false => Mode::None,
            _ => return Err(Error::Invalid("接入方式必须是 none、http 或 cli".into())),
        };
        next.enabled = next.mode != Mode::None;
        let integer = |key: &str, default: usize, max: usize, label: &str| {
            let value = &input[key];
            if value.is_null() {
                return Ok(default);
            }
            value
                .as_u64()
                .or_else(|| value.as_str()?.trim().parse().ok())
                .filter(|v| (1..=max as u64).contains(v))
                .map(|v| v as usize)
                .ok_or_else(|| Error::Invalid(format!("{label}必须是1到{max}之间的整数")))
        };
        next.port = integer("port", next.port.into(), u16::MAX.into(), "API端口")? as u16;
        next.max_page_size = integer(
            "maxPageSize",
            next.max_page_size,
            MAX_PAGE_LIMIT,
            "分页最大条数",
        )?;
        next.cli_max_sessions = integer(
            "cliMaxSessions",
            next.cli_max_sessions,
            MAX_CLI_SESSIONS,
            "CLI最大会话数",
        )?;
        Ok(next)
    }
}

#[derive(Default, Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Document {
    pub revision: u64,
    pub config: Settings,
}
