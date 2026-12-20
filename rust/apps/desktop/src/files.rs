use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::Value;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

use crate::{confirm, Desktop};

const MAX_CONFIG_SIZE: u64 = 64 * 1024;

pub fn select_directory(app: &AppHandle) -> Result<Option<PathBuf>> {
    app.dialog()
        .file()
        .set_title("选择文件传输根目录")
        .blocking_pick_folder()
        .map(|path| path.into_path().context("请选择本地目录"))
        .transpose()
}

// Called on a blocking worker after taking a snapshot of the RIB. Waiting for
// the native selector must not hold a database or protocol lifecycle lock.
pub fn save_mrt(app: &AppHandle, name: &str, encoded: &str) -> Result<Option<String>> {
    let Some(selection) = app
        .dialog()
        .file()
        .set_title("导出 BGP MRT 路由")
        .add_filter("MRT", &["mrt"])
        .set_file_name(name)
        .blocking_save_file()
    else {
        return Ok(None);
    };
    let path = selection.into_path().context("请选择本地文件")?;
    ensure!(
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mrt")),
        "请选择 .mrt 文件"
    );
    let dir = path.parent().context("无效的目标目录")?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&STANDARD.decode(encoded)?)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(&path)
        .context("无法写入 MRT，请确认目录可写且没有同名文件")?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

pub fn save_reply(app: &AppHandle, name: &str, data: &str) -> Result<bool> {
    let Some(selection) = app
        .dialog()
        .file()
        .set_title("保存完整 NETCONF 响应")
        .add_filter("XML", &["xml"])
        .set_file_name(name)
        .blocking_save_file()
    else {
        return Ok(false);
    };
    let path = selection.into_path().context("请选择本地文件")?;
    ensure!(
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("xml")),
        "请选择 .xml 文件"
    );
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("无效的目标目录")?)?;
    file.write_all(data.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(&path).context("无法保存 NETCONF XML")?;
    Ok(true)
}

fn read_config(path: &Path) -> Result<Value> {
    ensure!(fs::metadata(path)?.is_file(), "请选择普通 JSON 文件");
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_CONFIG_SIZE + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_CONFIG_SIZE,
        "配置文件不能超过 64 KiB"
    );
    let config: Value = serde_json::from_slice(&bytes).context("无法解析 Syslog 配置")?;
    // Config accepts missing values for startup defaults. An unrelated JSON
    // document must not silently reset the current configuration on import.
    ensure!(
        ["port", "enableUdp", "enableTcp", "maxMessageLength"]
            .iter()
            .all(|key| config.get(key).is_some()),
        "请选择由 NetNexus 导出的完整 Syslog 配置"
    );
    Ok(config)
}

fn write_config(directory: &Path, config: &Value) -> Result<PathBuf> {
    let dest = directory.join("netnexus-syslog.json");
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(&serde_json::to_vec_pretty(config)?)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(&dest)
        .context("无法写入 netnexus-syslog.json，请确认目录可写且没有同名文件")?;
    Ok(dest)
}

async fn selected(app: &AppHandle, path: PathBuf, importing: bool) -> Result<()> {
    let service = app
        .state::<Desktop>()
        .service
        .lock()
        .await
        .clone()
        .context("本地服务未就绪")?;
    let snapshot = service.syslog_config().await;
    if importing {
        let config = tauri::async_runtime::spawn_blocking(move || read_config(&path)).await??;
        if confirm(
            app,
            "导入会替换当前 Syslog 配置并刷新配置页，未保存的修改将丢失。",
            "导入",
            "取消",
        )
        .await
        {
            let revision = snapshot["revision"].as_u64().context("无法读取配置版本")?;
            service.set_syslog_config(config, revision).await?;
            if let Some(main) = app.get_webview_window("main") {
                main.eval("window.dispatchEvent(new Event('netnexus:config-changed'))")?;
            }
        }
    } else {
        let dest =
            tauri::async_runtime::spawn_blocking(move || write_config(&path, &snapshot["config"]))
                .await??;
        app.dialog()
            .message(format!("已导出至 {}", dest.display()))
            .title("Syslog 配置")
            .show(|_| {});
    }
    Ok(())
}

pub fn choose(app: AppHandle, importing: bool) {
    let dialog = app.dialog().file();
    let on_selection = move |selection: Option<tauri_plugin_dialog::FilePath>| {
        let Some(file) = selection else { return };
        tauri::async_runtime::spawn(async move {
            let result = match file.into_path() {
                Ok(path) => selected(&app, path, importing).await,
                Err(e) => Err(e.into()),
            };
            if let Err(e) = result {
                app.dialog()
                    .message(format!("{e:#}"))
                    .title("Syslog 配置操作失败")
                    .show(|_| {});
            }
        });
    };
    if importing {
        dialog
            .set_title("导入 Syslog 配置")
            .add_filter("JSON", &["json"])
            .pick_file(on_selection);
    } else {
        dialog
            .set_title("选择 Syslog 配置导出目录")
            .pick_folder(on_selection);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trip_does_not_overwrite_files() {
        let dir = tempfile::tempdir().unwrap();
        let data = serde_json::json!({"port": 5514, "enableUdp":true, "enableTcp":false, "maxMessageLength":8192});
        let path = write_config(dir.path(), &data).unwrap();
        assert!(write_config(dir.path(), &Value::Null).is_err());
        assert_eq!(read_config(&path).unwrap(), data);
        assert!(read_config(dir.path()).is_err());
        fs::write(&path, b"{}").unwrap();
        assert!(read_config(&path).is_err());
        fs::write(&path, vec![b' '; MAX_CONFIG_SIZE as usize + 1]).unwrap();
        assert!(read_config(&path).is_err());
    }
}
