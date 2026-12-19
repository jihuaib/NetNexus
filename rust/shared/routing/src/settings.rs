//! Stopped protocols expose JSON settings and file maintenance. Never open
//! a SQLite connection, recover a BMP catalog or query routes in the host.
use super::{profiles, Protocol};
use anyhow::{bail, Result};
use netnexus_bgp::BgpSettings;
use netnexus_bmp::BmpSettings;
use netnexus_storage::Secrets;
use serde_json::{json, Value};
use std::path::Path;

pub(super) fn call(
    protocol: Protocol,
    directory: &Path,
    method: &str,
    input: Option<&Value>,
) -> Result<Value> {
    match protocol {
        Protocol::Bgp => match method {
            "getRuntime" => Ok(json!({"running":false,"addressFamilies":[]})),
            "getRouteDatabaseInfo" => netnexus_bgp::database_files(directory, false),
            "deleteRouteDatabase" => netnexus_bgp::database_files(directory, true),
            "getDefaultMrtFiles" => netnexus_bgp::default_mrt_files(),
            _ => {
                // Drop the settings store (and its file lock) before a start.
                if let Some(key) = method.strip_prefix("load") {
                    return Ok(BgpSettings::new(directory)?.get(key));
                }
                if let (Some(key), Some(config)) = (method.strip_prefix("save"), input) {
                    return BgpSettings::new(directory)?.save(key, config);
                }
                bail!("BGP 未启动，请先启动 BGP 服务")
            }
        },
        Protocol::Bmp => match method {
            "getRuntimeState" => {
                Ok(json!({"running":false,"config":BmpSettings::new(directory)?.get()}))
            }
            "getPersistenceDatabaseInfo" => netnexus_bmp::database_files(directory, false),
            "deletePersistenceDatabase" => netnexus_bmp::database_files(directory, true),
            "loadBmpConfig" => Ok(BmpSettings::new(directory)?.get()),
            "saveBmpConfig" => {
                let config = input.ok_or_else(|| anyhow::anyhow!("缺少 BMP 配置"))?;
                profiles::credentials(&Secrets::new(directory), config)?;
                BmpSettings::new(directory)?.save(config)
            }
            "loadTcpAoSettings" | "saveTcpAoSettings" | "loadTcpMd5Settings"
            | "saveTcpMd5Settings" => profiles::settings(
                &Secrets::new(directory),
                &BmpSettings::new(directory)?.get(),
                method.ends_with("AoSettings"),
                input,
            ),
            _ => bail!("BMP 未启动，请先启动 BMP 服务"),
        },
    }
}
