use crate::wire::{valid_authorization_args, MAX_PRIVILEGE};
use regex::RegexSet;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::Duration,
};
use zeroize::Zeroizing;

const DEFAULT_PORT: u16 = 49;
const DEFAULT_HISTORY: usize = 500;
const MAX_HISTORY: usize = 10_000;
const DEFAULT_IDLE_MS: u64 = 120_000;
const MAX_IDLE_MS: u64 = i32::MAX as u64;

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    pub bind_address: Ipv4Addr,
    pub bind_address6: Ipv6Addr,
    pub enable_ipv6: bool,
    pub port: u16,
    pub max_history: usize,
    pub reject_unknown_clients: bool,
    pub allow_unencrypted: bool,
    idle_timeout_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind_address: Ipv4Addr::UNSPECIFIED,
            bind_address6: Ipv6Addr::UNSPECIFIED,
            enable_ipv6: true,
            port: DEFAULT_PORT,
            max_history: DEFAULT_HISTORY,
            reject_unknown_clients: false,
            allow_unencrypted: false,
            idle_timeout_ms: DEFAULT_IDLE_MS,
        }
    }
}

impl Config {
    pub fn idle_timeout(&self) -> Duration {
        Duration::from_millis(self.idle_timeout_ms)
    }
}

// The private launch request is deserialize-only. Client secrets and passwords
// never become part of the serializable listener settings or status.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Launch {
    #[serde(flatten)]
    config: Config,
    #[serde(default)]
    shared_secret: String,
    #[serde(default)]
    clients: Vec<ClientInput>,
    #[serde(default)]
    users: Vec<UserInput>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ClientInput {
    ip_address: String,
    secret: String,
    enabled: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct UserInput {
    username: String,
    password: String,
    enabled: Option<bool>,
    privilege_level: Option<u8>,
    service: String,
    permit_commands: Vec<String>,
    deny_commands: Vec<String>,
    authorization_args: Vec<String>,
}

pub struct User {
    pub password: Zeroizing<String>,
    service: String,
    permit: RegexSet,
    deny: RegexSet,
    args: Vec<String>,
}

impl User {
    fn compile(input: UserInput) -> Result<Self, String> {
        let privilege = input.privilege_level.unwrap_or(MAX_PRIVILEGE);
        if privilege > MAX_PRIVILEGE {
            return Err("用户权限等级必须为 0-15 的整数".into());
        }
        if input.password.is_empty() {
            return Err("用户密码不能为空".into());
        }
        let mut args = input.authorization_args;
        if !args.iter().any(|arg| arg.starts_with("priv-lvl=")) {
            args.push(format!("priv-lvl={privilege}"));
        }
        if !valid_authorization_args(&args) {
            return Err("授权参数过多或单个参数超过 255 字节".into());
        }
        let compile =
            |patterns| RegexSet::new(patterns).map_err(|_| "用户命令规则不是有效正则表达式");
        Ok(Self {
            password: Zeroizing::new(input.password),
            service: input.service,
            permit: compile(input.permit_commands)?,
            deny: compile(input.deny_commands)?,
            args,
        })
    }

    pub fn authorize(&self, service: &str, command: &str) -> Option<&[String]> {
        if !self.service.is_empty() && self.service != service {
            return None;
        }
        if !command.is_empty()
            && (self.deny.is_match(command)
                || (!self.permit.is_empty() && !self.permit.is_match(command)))
        {
            return None;
        }
        Some(&self.args)
    }
}

pub struct Access {
    default_secret: Zeroizing<String>,
    clients: HashMap<IpAddr, Zeroizing<String>>,
    pub users: HashMap<String, User>,
}

impl Access {
    pub fn secret(&self, peer: IpAddr, reject_unknown: bool) -> Option<&[u8]> {
        match self.clients.get(&peer.to_canonical()) {
            Some(secret) if !secret.is_empty() => Some(secret.as_bytes()),
            None if reject_unknown => None,
            _ => Some(self.default_secret.as_bytes()),
        }
    }
}

pub fn parse(value: &Value, loopback: bool) -> Result<(Config, Access), String> {
    let launch = Launch::deserialize(value)
        .map_err(|_| "HWTACACS+ 配置格式错误，请检查监听地址、端口、超时和用户策略")?;
    let mut config = launch.config;
    if !loopback && config.port == 0 {
        return Err("监听端口范围应为 1-65535".into());
    }
    if !(1..=MAX_HISTORY).contains(&config.max_history) {
        return Err(format!("日志上限范围 1-{MAX_HISTORY}"));
    }
    if !(1..=MAX_IDLE_MS).contains(&config.idle_timeout_ms) {
        return Err(format!("连接超时必须为 1-{MAX_IDLE_MS} 毫秒的整数"));
    }
    if loopback {
        config.bind_address = Ipv4Addr::LOCALHOST;
        config.bind_address6 = Ipv6Addr::LOCALHOST;
    }
    if launch.shared_secret.trim().is_empty() {
        return Err("共享密钥不能为空".into());
    }
    let mut access = Access {
        default_secret: Zeroizing::new(launch.shared_secret),
        clients: HashMap::new(),
        users: HashMap::new(),
    };
    for client in launch.clients {
        if client.enabled == Some(false) || client.ip_address.trim().is_empty() {
            continue;
        }
        let ip = client
            .ip_address
            .trim()
            .parse::<IpAddr>()
            .map_err(|_| "客户端 IP 地址无效")?;
        access
            .clients
            .entry(ip.to_canonical())
            .or_insert(Zeroizing::new(client.secret));
    }
    for user in launch.users {
        let name = user.username.trim();
        if user.enabled != Some(false) && !name.is_empty() {
            access.users.insert(name.to_owned(), User::compile(user)?);
        }
    }
    Ok((config, access))
}
