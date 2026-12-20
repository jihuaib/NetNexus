use std::sync::{atomic::Ordering, Mutex};
use std::time::Duration;

use netnexus_api::{bmp_monitor_key, yang_edit_context, Service, YANG_NOTIFICATIONS};
use tauri::{
    webview::NewWindowResponse, AppHandle, Manager, Url, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

use crate::Desktop;

const MAX_PENDING_WINDOWS: usize = 32;

const PROCESS_WINDOW_SIZE: (f64, f64) = (1180.0, 760.0);
const DEFAULT_WINDOW_SIZE: (f64, f64) = (1280.0, 820.0);
const MIN_WINDOW_SIZE: (f64, f64) = (900.0, 600.0);
const WINDOW_READY_TIMEOUT: Duration = Duration::from_secs(20);

pub const MONITOR: &str = "syslog-monitor";
const MONITOR_ROUTE: &str = "/monitor/syslog-message-log";
const GRPC_ROUTE: &str = "/monitor/grpc-message-log";
const SNMP_ROUTE: &str = "/monitor/snmp-trap";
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
    Grpc,
    Snmp,
    Process,
    Bmp(String),
    Yang(String),
}

impl Page {
    fn label(&self) -> String {
        match self {
            Self::Main => "main".into(),
            Self::Monitor => MONITOR.into(),
            Self::Grpc => "grpc-message-log".into(),
            Self::Snmp => "snmp-trap".into(),
            Self::Process => "process-resource-manager".into(),
            Self::Yang(route) if route == YANG_NOTIFICATIONS => "netconf-notifications".into(),
            Self::Yang(_) => "netconf-edit-config".into(),
            Self::Bmp(key) => format!("bmp-{}", key.trim_start_matches("source:")),
        }
    }

    fn route(&self) -> String {
        match self {
            Self::Main => "/".into(),
            Self::Monitor => MONITOR_ROUTE.into(),
            Self::Grpc => GRPC_ROUTE.into(),
            Self::Snmp => SNMP_ROUTE.into(),
            Self::Process => PROCESS_ROUTE.into(),
            Self::Yang(route) => route.clone(),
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
        if let Page::Yang(route) = &page {
            if route != YANG_NOTIFICATIONS {
                reuse_editor(app, window, route.clone());
                return;
            }
        }
        focus(window);
        return;
    }
    {
        let mut opening = state.opening_monitors.lock().unwrap();
        if opening.len() >= MAX_PENDING_WINDOWS || !opening.insert(label.clone()) {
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

// A different node reuses the editor window but gets a fresh, independently
// scoped grant. A document navigation reruns bootstrap, unlike a hash change.
fn reuse_editor(app: &AppHandle, window: WebviewWindow, route: String) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<Desktop>();
        let Some(service) = state.service.lock().await.clone() else {
            return;
        };
        let previous = {
            let mut current = state.editor_route.lock().unwrap();
            if current.is_none() {
                return;
            }
            current.replace(route.clone())
        };
        if let Some(previous) = previous.filter(|old| old != &route) {
            service.close_yang_monitor(&previous);
            let target = Url::parse(&service.window_url(&route)).map(|mut url| {
                url.set_query(Some("editor"));
                url
            });
            if !target.is_ok_and(|url| window.navigate(url).is_ok()) {
                service.close_yang_monitor(&route);
                let _ = window.destroy();
                app.dialog()
                    .message("无法切换 NETCONF 编辑节点，请重新打开。")
                    .show(|_| {});
                return;
            }
        }
        focus(window);
    });
}

const ROUTE_VIEWS: &str = "https://archive.routeviews.org/";
const RELEASES: &str = "https://github.com/jihuaib/NetNexus/releases";

fn open_external(site: &'static str) {
    // Never pass a user-supplied URL or a path from the renderer to the shell.
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(target_os = "linux")]
    let program = "xdg-open";
    #[cfg(windows)]
    let program = "explorer.exe";
    std::thread::spawn(move || {
        let _ = std::process::Command::new(program).arg(site).status();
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
        Page::Grpc => "gRPC 消息监控 - NetNexus",
        Page::Snmp => "SNMP Trap 监控 - NetNexus",
        Page::Process => "进程资源管理器 - NetNexus",
        Page::Yang(ref route) if route == YANG_NOTIFICATIONS => "NETCONF Notifications - NetNexus",
        Page::Yang(_) => "NETCONF edit-config - NetNexus",
        Page::Bmp(_) => "BMP Client 监控 - NetNexus",
    };
    let (width, height) = if page == Page::Process {
        PROCESS_WINDOW_SIZE
    } else {
        DEFAULT_WINDOW_SIZE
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
    let builder = WebviewWindowBuilder::new(app, label, WebviewUrl::External(url));
    // Let the main window's HTML file pickers handle MRT and JSON drops.
    // Tauri's native drop handler otherwise consumes them before the DOM.
    let builder = if is_main {
        builder.disable_drag_drop_handler()
    } else {
        builder
    };
    let window = builder
        .devtools(is_main && crate::actions::developer_tools_supported())
        .title(title)
        .inner_size(width, height)
        .min_inner_size(MIN_WINDOW_SIZE.0, MIN_WINDOW_SIZE.1)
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
                if url.fragment() == Some(SNMP_ROUTE) {
                    show_page(&handle, Page::Snmp);
                } else if url.fragment() == Some(GRPC_ROUTE) {
                    show_page(&handle, Page::Grpc);
                } else if url.fragment() == Some(PROCESS_ROUTE) {
                    show_process_monitor(&handle);
                } else if let Some(route) = url.fragment().filter(|route| {
                    *route == YANG_NOTIFICATIONS || yang_edit_context(route).is_some()
                }) {
                    show_page(&handle, Page::Yang(route.into()));
                } else if let Some(key) = url.fragment().and_then(bmp_monitor_key) {
                    show_page(&handle, Page::Bmp(key));
                }
            } else if is_main && url.as_str() == ROUTE_VIEWS {
                open_external(ROUTE_VIEWS);
            } else if is_main && url.as_str() == RELEASES {
                open_external(RELEASES);
            }
            NewWindowResponse::Deny
        })
        .build()
        .map_err(|_| {
            if let Page::Yang(route) = &page {
                service.close_yang_monitor(route);
            } else if page == Page::Snmp {
                service.close_snmp_monitor();
            } else if page == Page::Grpc {
                service.close_grpc_monitor();
            } else if page == Page::Process {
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
    } else if matches!(page, Page::Snmp | Page::Grpc) {
        let grpc = page == Page::Grpc;
        let watcher = service.clone();
        let monitor = window.clone();
        let task = tauri::async_runtime::spawn(async move {
            if grpc {
                watcher.wait_for_grpc_stop().await;
            } else {
                watcher.wait_for_snmp_stop().await;
            }
            let _ = monitor.destroy();
        });
        window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                task.abort();
                if grpc {
                    service.close_grpc_monitor();
                } else {
                    service.close_snmp_monitor();
                }
            }
        });
    } else if let Page::Yang(route) = page {
        let handle = app.clone();
        if route != YANG_NOTIFICATIONS {
            *app.state::<Desktop>().editor_route.lock().unwrap() = Some(route.clone());
        }
        window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                if route == YANG_NOTIFICATIONS {
                    service.close_yang_monitor(&route);
                } else if let Some(current) = handle
                    .state::<Desktop>()
                    .editor_route
                    .lock()
                    .unwrap()
                    .take()
                {
                    service.close_yang_monitor(&current);
                }
            }
        });
    } else if let Page::Bmp(key) = page {
        window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                service.close_bmp_monitor(key.clone());
            }
        });
    }

    let result = match tokio::time::timeout(WINDOW_READY_TIMEOUT, rx).await {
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
