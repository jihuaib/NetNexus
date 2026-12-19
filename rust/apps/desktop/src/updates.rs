use std::{sync::atomic::Ordering, time::Duration};

use anyhow::{ensure, Result};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_updater::{Config, UpdaterExt};

use crate::{confirm, shutdown, Desktop};

fn configured(config: &Config) -> bool {
    !config.pubkey.trim().is_empty()
        && !config.endpoints.is_empty()
        && config.endpoints.iter().all(|url| url.scheme() == "https")
        && config.require_signed_version
        && !config.allow_downgrades
        && !config.dangerous_accept_invalid_certs
        && !config.dangerous_accept_invalid_hostnames
        && !config.dangerous_insecure_transport_protocol
}

pub fn check(app: &AppHandle) {
    let config = app
        .config()
        .plugins
        .0
        .get("updater")
        .and_then(|v| serde_json::from_value::<Config>(v.clone()).ok());
    let reason = if cfg!(target_os = "linux") {
        Some("Linux 桌面版请通过发布的 .deb 安装包升级。")
    } else if !config.as_ref().is_some_and(configured) {
        Some("此版本尚未配置信任的签名公钥和 HTTPS 更新源，已禁用在线安装。")
    } else {
        None
    };
    if let Some(message) = reason {
        app.dialog().message(message).title("检查更新").show(|_| {});
        return;
    }
    let state = app.state::<Desktop>();
    if state.closing.load(Ordering::SeqCst) || state.updating.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = run(&app).await {
            app.dialog()
                .message(e.to_string())
                .title("更新失败")
                .show(|_| {});
        }
        app.state::<Desktop>()
            .updating
            .store(false, Ordering::SeqCst);
    });
}

async fn run(app: &AppHandle) -> Result<()> {
    let updater = app
        .updater_builder()
        .timeout(Duration::from_secs(60))
        .build()?;
    let Some(update) = updater.check().await? else {
        app.dialog()
            .message("已是最新版本。")
            .title("检查更新")
            .show(|_| {});
        return Ok(());
    };
    ensure!(
        update.download_url.scheme() == "https",
        "仅允许通过 HTTPS 下载更新"
    );
    if !confirm(
        app,
        &format!("发现 NetNexus {}，是否下载并验证签名？", update.version),
        "下载",
        "取消",
    )
    .await
    {
        return Ok(());
    }

    // The plugin checks the signature, including its version, before returning.
    // Never stop an active receiver in response to an unverified update.
    let bytes = update.download(|_, _| {}, || {}).await?;
    if !confirm(
        app,
        "签名已验证。安装将停止本机所有协议并退出 NetNexus。",
        "停止并安装",
        "取消",
    )
    .await
    {
        return Ok(());
    }
    if app.state::<Desktop>().closing.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    shutdown(app).await;
    if let Err(error) = update.install(bytes) {
        let handle = app.clone();
        app.dialog()
            .message(format!("安装失败。{error}\n请重新启动 NetNexus。"))
            .title("更新未完成")
            .show(move |_| handle.exit(1));
    } else {
        app.restart();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updater_requires_key_https_and_signed_versions() {
        let mut cfg = Config::default();
        assert!(!configured(&cfg));
        cfg.endpoints
            .push("https://example.com/latest.json".parse().unwrap());
        cfg.pubkey = "test".into();
        assert!(!configured(&cfg));
        cfg.require_signed_version = true;
        assert!(configured(&cfg));
        cfg.endpoints
            .push("http://example.com/current.json".parse().unwrap());
        assert!(!configured(&cfg));
    }
}
