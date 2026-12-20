#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod files;
mod menu;
mod updates;
mod windows;
mod wireshark;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use netnexus_api::Service;
use tauri::{
    webview::{Color, PageLoadEvent},
    AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
use tokio::sync::{oneshot, watch, Mutex, Notify};

#[derive(Default)]
struct Desktop {
    service: Mutex<Option<Service>>,
    splash_ready: watch::Sender<bool>,
    closing: AtomicBool,
    updates: updates::UpdateState,
    opening_monitors: std::sync::Mutex<std::collections::HashSet<String>>,
    editor_route: std::sync::Mutex<Option<String>>,
    monitor_ready: Notify,
}

const SPLASH_SIZE: (f64, f64) = (600.0, 500.0);
const SPLASH_BACKGROUND: Color = Color(244, 246, 248, 255);
const SPLASH_READY_TIMEOUT: Duration = Duration::from_secs(2);
const MIN_SPLASH_DURATION: Duration = Duration::from_millis(900);

fn create_splash(app: &AppHandle) -> tauri::Result<()> {
    WebviewWindowBuilder::new(app, "splash", WebviewUrl::App("splash.html".into()))
        .devtools(false)
        .title("NetNexus")
        .inner_size(SPLASH_SIZE.0, SPLASH_SIZE.1)
        .background_color(SPLASH_BACKGROUND)
        .decorations(false)
        .shadow(false)
        .visible(cfg!(windows))
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .center()
        .on_web_resource_request(|request, response| {
            // Tauri flattens a frontendDist file list. Adapt only the image
            // reference and leave the shared page's script and CSP intact.
            if request.uri().path() == "/splash.html" {
                let html = String::from_utf8_lossy(response.body()).replacen(
                    "./assets/logo.png",
                    "./logo.png",
                    1,
                );
                *response.body_mut() = html.into_bytes().into();
            }
        })
        .on_page_load(|window, page| {
            if page.event() == PageLoadEvent::Finished {
                window.state::<Desktop>().splash_ready.send_replace(true);
            }
        })
        .build()?;
    Ok(())
}

// Percentages displayed by the shared Electron/Tauri splash screen.
mod startup {
    pub const SPLASH_VISIBLE: u8 = 5;
    pub const SERVICE_STARTING: u8 = 34;
    pub const SERVICE_READY: u8 = 40;
    pub const API_READY: u8 = 74;
    pub const WINDOW_LOADING: u8 = 84;
    pub const WINDOW_RENDERED: u8 = 98;
    pub const COMPLETE: u8 = 100;
}

fn progress(app: &AppHandle, value: u8, message: &str) {
    if let Some(splash) = app.get_webview_window("splash") {
        let text = serde_json::json!(message);
        let _ = splash.eval(format!("window.updateProgress?.({value}, {text})"));
    }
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
                    "网络服务正在运行。退出将断开协议会话、停止接收并关闭监控窗口。",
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
    let mut ready = state.splash_ready.subscribe();
    // A slow splash must not block access to the application.
    let _ = tokio::time::timeout(SPLASH_READY_TIMEOUT, ready.wait_for(|v| *v)).await;
    if let Some(splash) = app.get_webview_window("splash") {
        let _ = splash.show();
        let _ = splash.set_focus();
    }
    let minimum = tokio::time::Instant::now() + MIN_SPLASH_DURATION;
    progress(app, startup::SPLASH_VISIBLE, "启动界面已显示");
    progress(app, startup::SERVICE_STARTING, "正在注册主进程服务...");
    let service = {
        let mut slot = state.service.lock().await;
        if state.closing.load(Ordering::SeqCst) {
            return Ok(());
        }
        if let Some(existing) = slot.as_ref() {
            existing.clone()
        } else {
            let handle = app.clone();
            let picker = app.clone();
            let xml = app.clone();
            let focus = app.clone();
            let service = Service::desktop_with_yang_dialogs(
                directory.clone(),
                move |name, data| files::save_mrt(&handle, name, data),
                move || files::select_directory(&picker),
                move |name, data| files::save_reply(&xml, name, data),
                move || windows::focus_main(&focus),
            )
            .await
            .map_err(|e| format!("本地服务启动失败。{e}"))?;
            service
                .register_desktop_actions(actions::NativeActions::new(app, directory))
                .map_err(|e| e.to_string())?;
            service
                .register_updater(updates::NativeUpdater(app.clone()))
                .map_err(|e| e.to_string())?;
            *slot = Some(service.clone());
            service
        }
    };

    progress(app, startup::SERVICE_READY, "主进程服务注册完成");
    progress(app, startup::API_READY, "HTTP API 已启动");
    progress(app, startup::WINDOW_LOADING, "正在加载主窗口资源...");
    let main = windows::prepare(app, service, windows::Page::Main).await?;
    progress(app, startup::WINDOW_RENDERED, "页面渲染完成");
    progress(app, startup::COMPLETE, "启动完成");
    tokio::time::sleep_until(minimum).await;
    windows::focus(main);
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
        let Err(error) = result else {
            updates::on_startup(&app).await;
            return;
        };
        progress(&app, 0, &format!("启动失败。{error}"));
        if let Some(splash) = app.get_webview_window("splash") {
            // Do not obscure the native retry dialog.
            let _ = splash.set_always_on_top(false);
        }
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
    netnexus_api::init_process_host();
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
            create_splash(handle)?;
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
