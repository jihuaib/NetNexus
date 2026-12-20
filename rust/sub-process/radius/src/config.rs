use crate::wire::*;
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::Duration,
};
use zeroize::{Zeroize, Zeroizing};

const DEFAULT_AUTH_PORT: u16 = 1812;
const DEFAULT_ACCOUNTING_PORT: u16 = 1813;
const DEFAULT_COA_PORT: u16 = 3799;
const DEFAULT_HISTORY: usize = 500;
const MAX_HISTORY: usize = 10_000;
const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(30);
const MAX_CACHE_TTL: Duration = Duration::from_hours(24);

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub auth_port: u16,
    pub accounting_port: u16,
    pub coa_port: u16,
    pub enable_auth: bool,
    pub enable_accounting: bool,
    pub enable_dynamic_auth: bool,
    pub enable_ipv6: bool,
    pub bind_address: Ipv4Addr,
    pub bind_address6: Ipv6Addr,
    pub require_message_authenticator: bool,
    pub reject_unknown_clients: bool,
    pub max_history: usize,
    duplicate_cache_ttl_ms: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auth_port: DEFAULT_AUTH_PORT,
            accounting_port: DEFAULT_ACCOUNTING_PORT,
            coa_port: DEFAULT_COA_PORT,
            enable_auth: true,
            enable_accounting: true,
            enable_dynamic_auth: true,
            enable_ipv6: true,
            bind_address: Ipv4Addr::UNSPECIFIED,
            bind_address6: Ipv6Addr::UNSPECIFIED,
            require_message_authenticator: false,
            reject_unknown_clients: false,
            max_history: DEFAULT_HISTORY,
            duplicate_cache_ttl_ms: DEFAULT_CACHE_TTL.as_millis() as u64,
        }
    }
}

fn enabled() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Client {
    ip_address: String,
    #[serde(default)]
    secret: String,
    #[serde(default = "enabled")]
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vendor {
    vendor_id: u32,
    #[serde(alias = "type")]
    vendor_type: u8,
    value: String,
}

#[derive(Default, Deserialize)]
#[serde(try_from = "String")]
pub enum AuthType {
    #[default]
    Pap,
    Chap,
    Challenge,
}

impl TryFrom<String> for AuthType {
    type Error = &'static str;

    fn try_from(input: String) -> Result<Self, Self::Error> {
        match input.trim().to_ascii_uppercase().as_str() {
            "" | "PAP" => Ok(Self::Pap),
            "CHAP" => Ok(Self::Chap),
            "CHALLENGE" => Ok(Self::Challenge),
            _ => Err("RADIUS 认证类型无效"),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub username: String,
    pub password: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub auth_type: AuthType,
    pub challenge_prompt: Option<String>,
    challenge_response: Option<String>,
    reply_message: Option<String>,
    service_type: Option<u32>,
    framed_protocol: Option<u32>,
    framed_ip_address: Option<Ipv4Addr>,
    framed_ipv6_prefix: Option<String>,
    framed_ip_netmask: Option<Ipv4Addr>,
    session_timeout: Option<u32>,
    idle_timeout: Option<u32>,
    class_attribute: Option<String>,
    #[serde(default)]
    filter_ids: Vec<String>,
    #[serde(default)]
    vendor_attributes: Vec<Vendor>,
    #[serde(skip)]
    pub accept: Attributes,
}

impl Drop for User {
    fn drop(&mut self) {
        self.password.zeroize();
        self.challenge_response.zeroize();
    }
}

impl User {
    pub fn challenge_answer(&self) -> &str {
        self.challenge_response
            .as_deref()
            .filter(|v| !v.is_empty())
            .unwrap_or(&self.password)
    }

    fn compile(&mut self) -> Result<(), &'static str> {
        self.username = self.username.trim().to_owned();
        if self.username.is_empty() || self.password.is_empty() {
            return Err("RADIUS 用户名和密码不能为空");
        }
        if self.username.len() > MAX_VALUE_BYTES {
            return Err("RADIUS 用户名过长");
        }
        match self.auth_type {
            AuthType::Pap if self.password.len() > MAX_PASSWORD_BYTES => {
                return Err("RADIUS PAP 密码过长");
            }
            AuthType::Challenge if self.challenge_answer().len() > MAX_PASSWORD_BYTES => {
                return Err("RADIUS Challenge 响应过长");
            }
            _ => {}
        }
        if self
            .challenge_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.len() > MAX_VALUE_BYTES)
        {
            return Err("RADIUS Challenge 提示过长");
        }
        let attrs = &mut self.accept;
        if let Some(msg) = &self.reply_message {
            attrs.push(REPLY_MESSAGE, msg.as_bytes())?;
        }
        for (kind, value) in [
            (SERVICE_TYPE, self.service_type),
            (FRAMED_PROTOCOL, self.framed_protocol),
            (SESSION_TIMEOUT, self.session_timeout),
            (IDLE_TIMEOUT, self.idle_timeout),
        ] {
            if let Some(value) = value {
                attrs.push(kind, &value.to_be_bytes())?;
            }
        }
        if let Some(ip) = self.framed_ip_address {
            attrs.push(FRAMED_IP_ADDRESS, &ip.octets())?;
        }
        if let Some(mask) = self.framed_ip_netmask {
            attrs.push(FRAMED_IP_NETMASK, &mask.octets())?;
        }
        if let Some(prefix) = &self.framed_ipv6_prefix {
            attrs.push(
                FRAMED_IPV6_PREFIX,
                &encode_prefix(prefix).ok_or("RADIUS IPv6 前缀无效")?,
            )?;
        }
        if let Some(class) = &self.class_attribute {
            attrs.push(CLASS, class.as_bytes())?;
        }
        for filter in &self.filter_ids {
            attrs.push(FILTER_ID, filter.as_bytes())?;
        }
        for vendor in &self.vendor_attributes {
            attrs.vendor(
                vendor.vendor_id,
                vendor.vendor_type,
                vendor.value.as_bytes(),
            )?;
        }
        Ok(())
    }
}

// Input only. Do not derive Debug or Serialize on records containing credentials.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Input {
    #[serde(flatten)]
    settings: Settings,
    shared_secret: String,
    #[serde(default)]
    clients: Vec<Client>,
    #[serde(default)]
    users: Vec<User>,
}

pub struct Config {
    pub settings: Settings,
    pub users: HashMap<String, User>,
    shared_secret: Zeroizing<String>,
    clients: HashMap<IpAddr, Zeroizing<String>>,
    wildcard: Option<Zeroizing<String>>,
}

impl Config {
    pub fn parse<'de>(value: impl serde::Deserializer<'de>) -> Result<Self, String> {
        // Never return serde's offending input through the public API.
        let input = Input::deserialize(value)
            .map_err(|_| "RADIUS 配置格式错误，请检查密钥、端口和用户属性")?;
        let settings = input.settings;
        if input.shared_secret.trim().is_empty() {
            return Err("共享密钥不能为空".into());
        }
        let mut ports = HashSet::new();
        for (enabled, port) in [
            (settings.enable_auth, settings.auth_port),
            (settings.enable_accounting, settings.accounting_port),
            (settings.enable_dynamic_auth, settings.coa_port),
        ] {
            if !enabled {
                continue;
            }
            if port == 0 {
                return Err("RADIUS 监听端口必须大于零".into());
            }
            if !ports.insert(port) {
                return Err("认证、计费和动态授权端口不能重复".into());
            }
        }
        if ports.is_empty() {
            return Err("至少需要启用一种 RADIUS 服务".into());
        }
        if !(1..=MAX_HISTORY).contains(&settings.max_history) {
            return Err(format!("RADIUS 历史记录数须为 1 至 {MAX_HISTORY}"));
        }
        if settings.duplicate_cache_ttl_ms == 0
            || Duration::from_millis(settings.duplicate_cache_ttl_ms) > MAX_CACHE_TTL
        {
            return Err("RADIUS 重复请求缓存时间无效".into());
        }
        let mut wildcard = None;
        let mut clients = HashMap::new();
        for client in input.clients.into_iter().filter(|c| c.enabled) {
            let address = client.ip_address.trim();
            if address == "*" {
                wildcard.get_or_insert(Zeroizing::new(client.secret));
            } else {
                let host = address
                    .trim_matches(['[', ']'])
                    .split('%')
                    .next()
                    .unwrap_or_default();
                let ip = host
                    .parse::<IpAddr>()
                    .map_err(|_| "RADIUS 客户端地址无效")?;
                clients
                    .entry(ip.to_canonical())
                    .or_insert(Zeroizing::new(client.secret));
            }
        }
        let mut users = HashMap::new();
        for mut user in input.users {
            user.compile()?;
            users.insert(user.username.clone(), user);
        }
        Ok(Self {
            settings,
            users,
            shared_secret: Zeroizing::new(input.shared_secret),
            clients,
            wildcard,
        })
    }

    pub fn ttl(&self) -> Duration {
        Duration::from_millis(self.settings.duplicate_cache_ttl_ms)
    }

    pub fn secret(&self, ip: IpAddr) -> Option<&[u8]> {
        let secret = self
            .clients
            .get(&ip.to_canonical())
            .or(self.wildcard.as_ref());
        match secret {
            Some(s) if !s.is_empty() => Some(s.as_bytes()),
            None if self.settings.reject_unknown_clients => None,
            _ => Some(self.shared_secret.as_bytes()),
        }
    }
}
