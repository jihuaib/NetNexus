use serde::{de::Error, Deserialize, Deserializer};
use serde_json::Value;
use std::{
    net::{Ipv4Addr, Ipv6Addr},
    str::FromStr,
};

const DHCP_PORT: u16 = 67;
const DHCP6_PORT: u16 = 547;
const DEFAULT_LEASE_SECONDS: u32 = 86400;
const MIN_LIFETIME_SECONDS: u32 = 60;
const MAX_LEASE_SECONDS: u32 = 2592000;
const DEFAULT_PREFERRED_SECONDS: u32 = 3600;
const DEFAULT_VALID_SECONDS: u32 = 7200;

// Vue uses empty strings for optional addresses.
fn optional_address<'de, D: Deserializer<'de>, A: FromStr>(
    input: D,
) -> Result<Option<A>, D::Error> {
    Option::<String>::deserialize(input)?
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().map_err(|_| D::Error::custom("IP 地址无效")))
        .transpose()
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Config {
    pub server_port: u16,
    #[serde(deserialize_with = "optional_address")]
    pub server_ip: Option<Ipv4Addr>,
    pub pool_start: Ipv4Addr,
    pub pool_end: Ipv4Addr,
    pub subnet_mask: Ipv4Addr,
    #[serde(deserialize_with = "optional_address")]
    pub gateway: Option<Ipv4Addr>,
    #[serde(deserialize_with = "optional_address")]
    pub dns1: Option<Ipv4Addr>,
    #[serde(deserialize_with = "optional_address")]
    pub dns2: Option<Ipv4Addr>,
    pub lease_time: u32,
    pub v6: Option<Config6>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server_port: DHCP_PORT,
            server_ip: None,
            pool_start: Ipv4Addr::new(192, 168, 1, 100),
            pool_end: Ipv4Addr::new(192, 168, 1, 200),
            subnet_mask: Ipv4Addr::new(255, 255, 255, 0),
            gateway: Some(Ipv4Addr::new(192, 168, 1, 1)),
            dns1: Some(Ipv4Addr::new(8, 8, 8, 8)),
            dns2: Some(Ipv4Addr::new(8, 8, 4, 4)),
            lease_time: DEFAULT_LEASE_SECONDS,
            v6: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Config6 {
    pub server_port: u16,
    pub pool_start: Ipv6Addr,
    pub pool_end: Ipv6Addr,
    pub preferred_lifetime: u32,
    pub valid_lifetime: u32,
    #[serde(deserialize_with = "optional_address")]
    pub dns1: Option<Ipv6Addr>,
    #[serde(deserialize_with = "optional_address")]
    pub dns2: Option<Ipv6Addr>,
}

impl Default for Config6 {
    fn default() -> Self {
        Self {
            server_port: DHCP6_PORT,
            pool_start: Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0x100),
            pool_end: Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0x1ff),
            preferred_lifetime: DEFAULT_PREFERRED_SECONDS,
            valid_lifetime: DEFAULT_VALID_SECONDS,
            dns1: Some(Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888)),
            dns2: Some(Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8844)),
        }
    }
}

impl Config {
    pub fn parse(input: Value) -> Result<Self, String> {
        let config: Self =
            serde_json::from_value(input).map_err(|_| "DHCP 配置字段或 IP 地址无效".to_owned())?;
        if config.server_port == 0 || config.v6.as_ref().is_some_and(|c| c.server_port == 0) {
            return Err("DHCP 监听端口范围为 1-65535".into());
        }
        if config.pool_start > config.pool_end {
            return Err("IPv4 地址池起始地址不能大于结束地址".into());
        }
        let mask = config.subnet_mask.to_bits();
        if mask.leading_ones() != mask.count_ones() {
            return Err("IPv4 子网掩码无效".into());
        }
        if !(MIN_LIFETIME_SECONDS..=MAX_LEASE_SECONDS).contains(&config.lease_time) {
            return Err(format!(
                "租约时间范围为 {MIN_LIFETIME_SECONDS}-{MAX_LEASE_SECONDS} 秒"
            ));
        }
        if let Some(v6) = &config.v6 {
            if v6.pool_start > v6.pool_end {
                return Err("IPv6 地址池起始地址不能大于结束地址".into());
            }
            if !(MIN_LIFETIME_SECONDS..=v6.valid_lifetime).contains(&v6.preferred_lifetime) {
                return Err(format!(
                    "IPv6 首选生命周期不能小于 {MIN_LIFETIME_SECONDS} 秒或超过有效生命周期"
                ));
            }
        }
        Ok(config)
    }
}
