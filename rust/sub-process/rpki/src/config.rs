//! Public configuration is a projection. Kernel credentials are supplied separately at launch.
use crate::rtr::{V0, V2};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};

const DEFAULT_PORT: u16 = 8282;
const MAX_PROFILE_ID_BYTES: usize = 64;

pub fn normalize(input: &Value) -> Result<Value> {
    let object = input.as_object().context("RPKI配置格式无效")?;
    let number = |name: &str, default: u16| -> Result<u16> {
        match object.get(name) {
            None | Some(Value::Null) => Ok(default),
            Some(Value::String(n)) => n.trim().parse().context("RPKI配置需要整数"),
            Some(v) => {
                u16::try_from(v.as_u64().context("RPKI配置需要整数")?).context("RPKI配置值超出范围")
            }
        }
    };
    let port = number("port", DEFAULT_PORT)?;
    ensure!(port != 0, "RPKI服务端口必须是1-65535之间的整数");
    let version = number("maxProtocolVersion", V2.into())?;
    ensure!(
        (u16::from(V0)..=u16::from(V2)).contains(&version),
        "RPKI最高协议版本无效"
    );
    let text = |name: &str, default: &'static str| -> Result<&str> {
        match object.get(name) {
            None | Some(Value::Null) => Ok(default),
            Some(value) => value.as_str().context("RPKI配置需要字符串"),
        }
    };
    let format = text("aspaFormat", "latest")?;
    ensure!(
        matches!(format, "latest" | "legacy"),
        "RPKI ASPA编码格式无效"
    );
    let mut config = json!({
        "port":port.to_string(),"maxProtocolVersion":version,"aspaFormat":format,
        "authType":"none","tcpAoProfileId":"","tcpMd5ProfileId":""
    });
    for field in ["maxConcurrentSnapshots", "resetSnapshotTimeoutMs"] {
        if let Some(value) = input[field].as_u64().filter(|v| *v > 0) {
            config[field] = value.into();
        }
    }
    let (mode, field) = match text("authType", "none")?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "none" | "" => return Ok(config),
        "tcp-md5" | "md5" => ("tcp-md5", "tcpMd5ProfileId"),
        "tcp-ao" => ("tcp-ao", "tcpAoProfileId"),
        _ => bail!("不支持的RPKI认证方式"),
    };
    let id = text(field, "")?.trim();
    ensure!(
        (1..=MAX_PROFILE_ID_BYTES).contains(&id.len())
            && id.as_bytes()[0].is_ascii_alphanumeric()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
        "认证Profile配置ID格式无效"
    );
    config["authType"] = mode.into();
    config[field] = id.into();
    Ok(config)
}
