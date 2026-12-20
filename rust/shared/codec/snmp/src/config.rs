//! Resolve private launch options. No credentials enter notification records.
use anyhow::{anyhow, bail, ensure, Context, Result};
use async_snmp::{
    AuthProtocol, DesSaltState, LocalEngine, PersistedDesSaltState, PrivProtocol, UsmUser,
};
use serde_json::Value;
use std::io;

pub const DEFAULT_COMMUNITY: &str = "public";
const MAX_USER_BYTES: usize = 32;
const MIN_PASSWORD_CHARS: usize = 8;

pub struct Policy<'a> {
    pub community: Option<&'a str>,
    pub user: Option<UsmUser>,
}

impl<'a> Policy<'a> {
    pub fn parse(config: &'a Value) -> Result<Self> {
        ensure!(config.is_object(), "SNMP 配置格式错误");
        let versions = match config.get("supportedVersions") {
            None => &[][..],
            Some(v) => v.as_array().context("SNMP 版本列表格式错误")?.as_slice(),
        };
        let mut community_enabled = versions.is_empty();
        let mut usm_enabled = false;
        for version in versions {
            match version.as_str() {
                Some("v1" | "v2c") => community_enabled = true,
                Some("v3") => usm_enabled = true,
                _ => bail!("不支持的 SNMP 版本"),
            }
        }
        let community = if community_enabled {
            let community = match config.get("community") {
                None => DEFAULT_COMMUNITY,
                Some(value) => value.as_str().context("请输入 Community 字符串")?,
            };
            ensure!(!community.is_empty(), "请输入 Community 字符串");
            Some(community)
        } else {
            None
        };
        let user = usm_enabled.then(|| user(config)).transpose()?;
        Ok(Self { community, user })
    }
}

fn user(config: &Value) -> Result<UsmUser> {
    let name = config["v3Username"]
        .as_str()
        .context("请输入 SNMPv3 用户名")?;
    ensure!(
        !name.trim().is_empty() && name.len() <= MAX_USER_BYTES,
        "SNMPv3 用户名为 1-32 字节"
    );
    let user = UsmUser::new(name.to_owned());
    let privacy = match config.get("securityLevel").and_then(Value::as_str) {
        None if config.get("securityLevel").is_none() => return Ok(user),
        Some("noAuthNoPriv") => return Ok(user),
        Some("authNoPriv") => None,
        Some("authPriv") => Some(match config["privProtocol"].as_str() {
            Some("DES") => PrivProtocol::Des,
            Some("AES") => PrivProtocol::Aes128,
            Some("AES192") => PrivProtocol::Aes192Blumenthal,
            // Matches net-snmp's aes256b, including short authentication keys.
            Some("AES256") => PrivProtocol::Aes256Blumenthal,
            _ => bail!("不支持的 SNMPv3 加密协议"),
        }),
        _ => bail!("不支持的 SNMPv3 安全级别"),
    };
    let auth = config["authProtocol"]
        .as_str()
        .unwrap_or_default()
        .parse::<AuthProtocol>()
        .map_err(|_| anyhow!("不支持的 SNMPv3 认证协议"))?;
    let password = config["authPassword"].as_str().unwrap_or_default();
    ensure!(
        password.chars().count() >= MIN_PASSWORD_CHARS,
        "认证密码至少 8 位"
    );
    if let Some(protocol) = privacy {
        let key = config["privPassword"].as_str().unwrap_or_default();
        ensure!(
            key.chars().count() >= MIN_PASSWORD_CHARS,
            "加密密码至少 8 位"
        );
        user.auth_priv(auth, password, protocol, key)
    } else {
        user.auth(auth, password)
    }
    .map_err(|_| anyhow!("SNMPv3 认证配置无效"))
}

// The worker acquired the exclusive engine lease and persisted the new boots
// epoch before constructing LocalEngine. Use that same commit for DES replies.
// Every listener of this engine must continue the same salt sequence.
pub fn prepare_des(engine: &LocalEngine) -> Result<()> {
    if engine.des_salt_state().is_some() {
        return Ok(());
    }
    let authoritative = engine
        .authoritative_engine()
        .context("SNMPv3 引擎尚未持久化")?;
    let boots = authoritative.engine_boots();
    let verify = |state: &PersistedDesSaltState| {
        if state.engine_boots() == authoritative.persisted_state().engine_boots() {
            Ok(())
        } else {
            Err(io::Error::other("SNMPv3 DES 引擎启动计数不匹配"))
        }
    };
    let salt = if boots == 1 {
        DesSaltState::install(verify)?
    } else {
        DesSaltState::restart(PersistedDesSaltState::new(boots - 1)?, verify)?
    };
    engine.set_des_salt_state(Some(salt))?;
    Ok(())
}
