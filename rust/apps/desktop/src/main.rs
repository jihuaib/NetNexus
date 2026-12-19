#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod files;
mod menu;
mod updates;
mod windows;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use netnexus_api::Service;
use tauri::{AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
use tokio::sync::{oneshot, Mutex, Notify};

#[derive(Default)]
struct Desktop {
    service: Mutex<Option<Service>>,
    closing: AtomicBool,
    updating: AtomicBool,
    opening_monitor: AtomicBool,
    monitor_ready: Notify,
}

async fn confirm(app: &AppHandle, message: &str, yes: &str, no: &str) -> bool {
    let (tx, rx) = oneshot::channel();
    app.dialog()
        .message(message)
        .title("NetNexus")
        .buttons(MessageDialogButtons::OkCancelCustom(yes.into(), no.into()))
        .show(move |answer| {
            let _ = tx.send(answer);
        });
    rx.await.unwrap_or(false)
}

async fn shutdown(app: &AppHandle) {
    if let Some(service) = app.state::<Desktop>().service.lock().await.take() {
        service.shutdown().await;
    }
}

// Closing a monitor is deliberately not routed here. Only the owning desktop
// instance may request process shutdown, including from the OS quit action.
fn request_exit(app: &AppHandle) {
    if app.state::<Desktop>().closing.swap(true, Ordering::SeqCst) {
        return;
    }

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<Desktop>();
        let service = state.service.lock().await.clone();
        if let Some(service) = service {
            if service.running().await
                && !confirm(
                    &app,
                    "Syslog 正在运行。退出将停止接收消息并关闭监控窗口。",
                    "停止并退出",
                    "取消",
                )
                .await
            {
                state.closing.store(false, Ordering::SeqCst);
                return;
            }
        }
        shutdown(&app).await;
        app.exit(0);
    });
}

async fn start(app: &AppHandle, directory: std::path::PathBuf) -> Result<(), String> {
    let state = app.state::<Desktop>();
    let service = {
        let mut slot = state.service.lock().await;
        if state.closing.load(Ordering::SeqCst) {
            return Ok(());
        }
        if let Some(existing) = slot.as_ref() {
            existing.clone()
        } else {
            let service = Service::desktop(directory)
                .await
                .map_err(|e| format!("本地服务启动失败。{e}"))?;
            *slot = Some(service.clone());
            service
        }
    };

    if let Some(splash) = app.get_webview_window("splash") {
        let _ =
            splash.eval("document.querySelector('[role=status]').textContent='正在同步服务状态…'");
    }
    windows::open(app, service, windows::Page::Main).await?;
    if let Some(splash) = app.get_webview_window("splash") {
        let _ = splash.destroy();
    }
    Ok(())
}

async fn launch(app: AppHandle) {
    loop {
        let result = match app.path().app_data_dir() {
            Ok(dir) => start(&app, dir).await,
            Err(e) => Err(format!("无法打开应用数据目录。{e}")),
        };
        let Err(error) = result else { return };
        if !confirm(&app, &error, "重试", "退出").await {
            request_exit(&app);
            return;
        }
    }
}

async fn wait_for(reason: &str, check: impl Fn() -> bool) -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("{reason}"))
}

async fn check_windows(app: &AppHandle) -> anyhow::Result<()> {
    use anyhow::{ensure, Context};
    let main = app.get_webview_window("main").context("找不到主窗口")?;
    ensure!(app.tray_by_id("netnexus").is_some(), "系统托盘未注册");
    let action = |id: &str| menu::on_event(app, tauri::menu::MenuEvent { id: id.into() });
    let focused = || matches!(main.is_visible(), Ok(true)) && matches!(main.is_focused(), Ok(true));
    wait_for("主窗口未显示", || {
        matches!(main.is_visible(), Ok(true))
    })
    .await?;
    println!("NETNEXUS_DESKTOP_READY");
    wait_for("系统未将焦点交给主窗口", focused).await?;
    for relaunch in [false, true] {
        action("tray");
        wait_for("主窗口未隐藏", || {
            matches!(main.is_visible(), Ok(false))
        })
        .await?;
        if relaunch {
            let status = tauri::async_runtime::spawn_blocking(|| {
                std::process::Command::new(std::env::current_exe()?)
                    .arg(format!("--smoke-probe={}", std::process::id()))
                    .status()
            })
            .await??;
            ensure!(status.success(), "第二实例未被现有实例接管");
            wait_for("第二实例未聚焦主窗口", focused).await?;
        } else {
            action("show");
            wait_for("托盘未恢复主窗口", focused).await?;
        }
    }

    // Reopening must exchange a fresh scoped credential and load the snapshot
    // from the same running service after the first monitor is destroyed.
    for _ in 0..2 {
        main.eval("window.open('/#/monitor/syslog-message-log', '_blank')")?;
        tokio::time::timeout(
            Duration::from_secs(25),
            app.state::<Desktop>().monitor_ready.notified(),
        )
        .await
        .context("监控窗口未就绪")?;
        app.get_webview_window(windows::MONITOR)
            .context("找不到监控窗口")?
            .close()?;
        wait_for("监控窗口未关闭", || {
            app.get_webview_window(windows::MONITOR).is_none()
        })
        .await?;
    }
    Ok(())
}

async fn smoke_test(app: AppHandle) {
    let data = tempfile::tempdir();
    let result = async {
        let dir = data.as_ref().map_err(|e| e.to_string())?;
        start(&app, dir.path().to_owned()).await?;
        check_windows(&app).await.map_err(|e| e.to_string())
    }
    .await;

    shutdown(&app).await;
    drop(data);
    match result {
        Ok(()) => {
            println!("NETNEXUS_DESKTOP_SMOKE_OK");
            app.exit(0);
        }
        Err(error) => {
            eprintln!("NetNexus smoke test failed: {error}");
            app.exit(1);
        }
    }
}

fn main() {
    let smoke = std::env::args_os().any(|arg| arg == "--smoke-test");
    let probe = std::env::args_os().find_map(|arg| {
        arg.to_str()?
            .strip_prefix("--smoke-probe=")?
            .parse::<u32>()
            .ok()
    });
    let mut context = tauri::generate_context!();
    // Isolate the primary/probe pair from both normal use and concurrent tests.
    if smoke || probe.is_some() {
        let owner = probe.unwrap_or_else(std::process::id);
        context
            .config_mut()
            .identifier
            .push_str(&format!(".smoke{owner}"));
    }
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            windows::focus_main(app)
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(Desktop::default())
        .setup(move |app| {
            let handle = app.handle();
            if probe.is_some() {
                // Only reached if the single-instance plugin did not forward.
                handle.exit(2);
                return Ok(());
            }
            WebviewWindowBuilder::new(handle, "splash", WebviewUrl::App("index.html".into()))
                .title("NetNexus")
                .inner_size(440.0, 210.0)
                .decorations(false)
                .resizable(false)
                .center()
                .build()?;
            menu::install(handle)?;
            if smoke {
                tauri::async_runtime::spawn(smoke_test(handle.clone()));
            } else {
                tauri::async_runtime::spawn(launch(handle.clone()));
            }
            Ok(())
        })
        .on_menu_event(menu::on_event)
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if matches!(window.label(), "main" | "splash") {
                    api.prevent_close();
                    request_exit(window.app_handle());
                }
            }
        })
        .build(context)
        .expect("无法初始化 NetNexus 桌面运行环境");

    app.run(|app, event| match event {
        RunEvent::ExitRequested {
            api, code: None, ..
        } => {
            api.prevent_exit();
            request_exit(app);
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => windows::focus_main(app),
        _ => {}
    });
}
