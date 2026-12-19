use std::sync::{atomic::Ordering, Mutex};
use std::time::Duration;

use netnexus_api::{bmp_monitor_key, Service};
use tauri::{
    webview::NewWindowResponse, AppHandle, Manager, Url, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

use crate::Desktop;

pub const MONITOR: &str = "syslog-monitor";
const MONITOR_ROUTE: &str = "/monitor/syslog-message-log";
const PROCESS_ROUTE: &str = "/monitor/process-resource-manager";

// These navigation attempts are intercepted before any network request. The
// loopback app never receives a Tauri capability, including for this signal.
const READY_SCRIPT: &str = r#"
    window.addEventListener('netnexus:ready', () => location.replace('/.desktop/ready'), {once:true});
    window.addEventListener('netnexus:error', () => location.replace('/.desktop/error'), {once:true});
"#;

#[derive(PartialEq)]
pub enum Page {
    Main,
    Monitor,
    Process,
    Bmp(String),
}

impl Page {
    fn label(&self) -> String {
        match self {
            Self::Main => "main".into(),
            Self::Monitor => MONITOR.into(),
            Self::Process => "process-resource-manager".into(),
            Self::Bmp(key) => format!("bmp-{}", key.trim_start_matches("source:")),
        }
    }

    fn route(&self) -> String {
        match self {
            Self::Main => "/".into(),
            Self::Monitor => MONITOR_ROUTE.into(),
            Self::Process => PROCESS_ROUTE.into(),
            Self::Bmp(key) => format!("/monitor/bmp-client?clientKey={key}"),
        }
    }
}

pub(super) fn focus(window: WebviewWindow) {
    // A macOS application can be hidden independently of its windows (Cmd+H).
    #[cfg(target_os = "macos")]
    let _ = window.app_handle().show();
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
}

pub fn focus_main(app: &AppHandle) {
    if let Some(window) = app
        .get_webview_window("splash")
        .or_else(|| app.get_webview_window("main"))
    {
        focus(window);
    }
}

fn same_origin(url: &Url, origin: &str) -> bool {
    url.scheme() == "http"
        && url.username().is_empty()
        && url.password().is_none()
        && url.origin().ascii_serialization() == origin
}

fn monitor_request(url: &Url, origin: &str) -> bool {
    same_origin(url, origin)
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment() == Some(MONITOR_ROUTE)
}

pub fn show_monitor(app: &AppHandle) {
    show_page(app, Page::Monitor);
}

pub fn show_process_monitor(app: &AppHandle) {
    show_page(app, Page::Process);
}

fn show_page(app: &AppHandle, page: Page) {
    let state = app.state::<Desktop>();
    if state.closing.load(Ordering::SeqCst) {
        return;
    }
    let label = page.label();
    if let Some(window) = app.get_webview_window(&label) {
        focus(window);
        return;
    }
    {
        let mut opening = state.opening_monitors.lock().unwrap();
        if opening.len() >= 32 || !opening.insert(label.clone()) {
            return;
        }
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<Desktop>();
        let service = state.service.lock().await.clone();
        if let Some(service) = service {
            let syslog = page == Page::Monitor;
            match prepare(&app, service, page).await {
                Ok(window) => {
                    focus(window);
                    if syslog {
                        state.monitor_ready.notify_one();
                    }
                }
                Err(message) => {
                    app.dialog().message(message).title("监控窗口").show(|_| {});
                }
            }
        }
        state.opening_monitors.lock().unwrap().remove(&label);
    });
}

fn open_routeviews() {
    // Never pass a user-supplied URL or a path from the renderer to the shell.
    const ARCHIVE: &str = "https://archive.routeviews.org/";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(target_os = "linux")]
    let program = "xdg-open";
    #[cfg(windows)]
    let program = "explorer.exe";
    std::thread::spawn(move || {
        let _ = std::process::Command::new(program).arg(ARCHIVE).status();
    });
}

// Keep the window hidden until the caller is ready to present the painted page.
pub async fn prepare(
    app: &AppHandle,
    service: Service,
    page: Page,
) -> Result<WebviewWindow, String> {
    let label = page.label();
    let title = match page {
        Page::Main => "NetNexus",
        Page::Monitor => "Syslog 消息监控 - NetNexus",
        Page::Process => "进程资源管理器 - NetNexus",
        Page::Bmp(_) => "BMP Client 监控 - NetNexus",
    };
    let (width, height) = if page == Page::Process {
        (1180.0, 760.0)
    } else {
        (1280.0, 820.0)
    };
    let is_main = page == Page::Main;
    let origin = service.origin();
    let nav_origin = origin.clone();
    let handle = app.clone();
    let url = service
        .window_url(&page.route())
        .parse()
        .map_err(|_| "无法生成本机窗口地址")?;
    let (tx, rx) = oneshot::channel();
    let sender = Mutex::new(Some(tx));
    let window = WebviewWindowBuilder::new(app, label, WebviewUrl::External(url))
        .title(title)
        .inner_size(width, height)
        .min_inner_size(900.0, 600.0)
        .prevent_overflow()
        .center()
        .maximized(page == Page::Main)
        .visible(false)
        .initialization_script(READY_SCRIPT)
        .on_navigation(move |url| {
            if !same_origin(url, &nav_origin) {
                return false;
            }
            let outcome = match url.path() {
                "/" => return true,
                "/.desktop/ready" => Ok(()),
                "/.desktop/error" => Err("无法登录或读取服务状态。"),
                _ => return false,
            };
            if let Some(sender) = sender.lock().unwrap().take() {
                let _ = sender.send(outcome);
            }
            false
        })
        .on_new_window(move |url, _| {
            if is_main && monitor_request(&url, &origin) {
                // Always mint a fresh scoped bootstrap. Never carry the
                // opener's credential, query string or opener relationship.
                show_monitor(&handle);
            } else if is_main
                && same_origin(&url, &origin)
                && url.path() == "/"
                && url.query().is_none()
            {
                if url.fragment() == Some(PROCESS_ROUTE) {
                    show_process_monitor(&handle);
                } else if let Some(key) = url.fragment().and_then(bmp_monitor_key) {
                    show_page(&handle, Page::Bmp(key));
                }
            } else if is_main && url.as_str() == "https://archive.routeviews.org/" {
                open_routeviews();
            }
            NewWindowResponse::Deny
        })
        .build()
        .map_err(|_| {
            if page == Page::Process {
                service.close_process_monitor();
            }
            format!("无法创建 {title} 窗口。")
        })?;

    if page == Page::Process {
        window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                service.close_process_monitor();
            }
        });
    } else if let Page::Bmp(key) = page {
        window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                service.close_bmp_monitor(key.clone());
            }
        });
    }

    let result = match tokio::time::timeout(Duration::from_secs(20), rx).await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(_)) => Err("窗口已关闭。"),
        Err(_) => Err("等待页面加载超时，请重试。"),
    };
    if let Err(reason) = result {
        let _ = window.destroy();
        return Err(format!("{title} 启动失败。{reason}"));
    }
    Ok(window)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: &str = "http://127.0.0.1:47631";

    #[test]
    fn monitor_is_an_exact_same_origin_capability_request() {
        assert!(monitor_request(
            &format!("{ORIGIN}/#{MONITOR_ROUTE}").parse().unwrap(),
            ORIGIN
        ));
        for candidate in [
            "http://127.0.0.1:47632/#/monitor/syslog-message-log",
            "http://localhost:47631/#/monitor/syslog-message-log",
            "http://other@127.0.0.1:47631/#/monitor/syslog-message-log",
            "http://127.0.0.1:47631/?x=1#/monitor/syslog-message-log",
            "http://127.0.0.1:47631/#/monitor/syslog-message-log?token=abc",
            "http://127.0.0.1:47631/#/monitor/bmp-client",
            "http://127.0.0.1:47631/api/v2/#/monitor/syslog-message-log",
            "file:///tmp/test",
            "javascript:alert(1)",
        ] {
            assert!(
                !monitor_request(&candidate.parse().unwrap(), ORIGIN),
                "{candidate}"
            );
        }
    }
}
