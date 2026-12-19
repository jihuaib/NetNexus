use std::sync::{atomic::Ordering, Mutex};
use std::time::Duration;

use netnexus_api::Service;
use tauri::{
    webview::NewWindowResponse, AppHandle, Manager, Url, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

use crate::Desktop;

pub const MONITOR: &str = "syslog-monitor";
const MONITOR_ROUTE: &str = "/monitor/syslog-message-log";

// These navigation attempts are intercepted before any network request. The
// loopback app never receives a Tauri capability, including for this signal.
const READY_SCRIPT: &str = r#"
    window.addEventListener('netnexus:ready', () => location.replace('/.desktop/ready'), {once:true});
    window.addEventListener('netnexus:error', () => location.replace('/.desktop/error'), {once:true});
"#;

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Main,
    Monitor,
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
    let state = app.state::<Desktop>();
    if state.closing.load(Ordering::SeqCst) || state.opening_monitor.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<Desktop>();
        if let Some(window) = app.get_webview_window(MONITOR) {
            focus(window);
        } else {
            let service = state.service.lock().await.clone();
            if let Some(service) = service {
                match prepare(&app, service, Page::Monitor).await {
                    Ok(window) => {
                        focus(window);
                        state.monitor_ready.notify_one();
                    }
                    Err(message) => {
                        app.dialog().message(message).title("监控窗口").show(|_| {});
                    }
                }
            }
        }
        state.opening_monitor.store(false, Ordering::SeqCst);
    });
}

// Keep the window hidden until the caller is ready to present the painted page.
pub async fn prepare(
    app: &AppHandle,
    service: Service,
    page: Page,
) -> Result<WebviewWindow, String> {
    let (label, title, route) = match page {
        Page::Main => ("main", "NetNexus", "/"),
        Page::Monitor => (MONITOR, "Syslog 消息监控 - NetNexus", MONITOR_ROUTE),
    };
    let origin = service.origin();
    let nav_origin = origin.clone();
    let handle = app.clone();
    let url = service
        .window_url(route)
        .parse()
        .map_err(|_| "无法生成本机窗口地址")?;
    let (tx, rx) = oneshot::channel();
    let sender = Mutex::new(Some(tx));
    let window = WebviewWindowBuilder::new(app, label, WebviewUrl::External(url))
        .title(title)
        .inner_size(1280.0, 820.0)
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
            if page == Page::Main && monitor_request(&url, &origin) {
                // Always mint a fresh scoped bootstrap. Never carry the
                // opener's credential, query string or opener relationship.
                show_monitor(&handle);
            }
            NewWindowResponse::Deny
        })
        .build()
        .map_err(|_| format!("无法创建 {title} 窗口。"))?;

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
