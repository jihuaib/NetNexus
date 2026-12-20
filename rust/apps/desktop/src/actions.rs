use crate::{windows, wireshark};
use anyhow::{ensure, Context, Result};
use netnexus_api::{DesktopActions, WebviewInfo, WiresharkAction};
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Mutex};
use tauri::{AppHandle, Manager};

pub struct NativeActions {
    app: AppHandle,
    directory: PathBuf,
    plugin: Mutex<()>,
}

impl NativeActions {
    pub fn new(app: &AppHandle, directory: PathBuf) -> Self {
        Self {
            app: app.clone(),
            directory,
            plugin: Mutex::new(()),
        }
    }
}

impl DesktopActions for NativeActions {
    fn webview_info(&self) -> WebviewInfo {
        WebviewInfo {
            tauri: tauri::VERSION,
            engine: if cfg!(windows) {
                "WebView2"
            } else if cfg!(target_os = "macos") {
                "WKWebView"
            } else {
                "WebKitGTK"
            },
            version: tauri::webview_version().ok(),
        }
    }

    fn open_developer_tools(&self) -> Result<()> {
        open_developer_tools(&self.app)
    }

    fn wireshark(&self, action: WiresharkAction) -> Result<Value> {
        let _guard = self
            .plugin
            .try_lock()
            .ok()
            .context("正在操作 Wireshark 插件，请稍后重试")?;
        let mut status = wireshark::perform(action)?;
        status["appUserDataPath"] = json!(self.directory);
        Ok(status)
    }
}

pub fn developer_tools_supported() -> bool {
    #[cfg(target_os = "macos")]
    return objc2::available!(macos = 10.15);
    #[cfg(not(target_os = "macos"))]
    true
}

pub fn open_developer_tools(app: &AppHandle) -> Result<()> {
    ensure!(
        developer_tools_supported(),
        "开发人员选项需要 macOS 10.15 或更高版本"
    );
    let main = app.get_webview_window("main").context("主窗口尚未就绪")?;
    windows::focus_main(app);
    main.open_devtools();
    Ok(())
}
