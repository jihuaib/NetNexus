use tauri::{
    menu::{MenuBuilder, MenuEvent, MenuItem, SubmenuBuilder},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager,
};
use tauri_plugin_dialog::DialogExt;

use crate::{actions, files, request_exit, updates, windows};

pub fn install(app: &AppHandle) -> tauri::Result<()> {
    let quit = MenuItem::with_id(app, "exit", "退出 NetNexus", true, Some("CmdOrCtrl+Q"))?;
    let netnexus = SubmenuBuilder::new(app, "NetNexus")
        .text("about", "关于 NetNexus")
        .text("updates", "检查更新…")
        .separator()
        .text("settings", "设置…")
        .text("developer", "开发人员选项")
        .separator()
        .item(&quit)
        .build()?;
    let file = SubmenuBuilder::new(app, "文件")
        .text("import", "导入 Syslog 配置…")
        .text("export", "导出 Syslog 配置到目录…")
        .build()?;
    let edit = SubmenuBuilder::new(app, "编辑")
        .undo_with_text("撤销")
        .redo_with_text("重做")
        .separator()
        .cut_with_text("剪切")
        .copy_with_text("复制")
        .paste_with_text("粘贴")
        .select_all_with_text("全选")
        .build()?;
    let window = SubmenuBuilder::new(app, "窗口")
        .text("show", "显示主窗口")
        .text("monitor", "Syslog 消息监控")
        .text("processes", "进程资源管理器")
        .separator()
        .minimize_with_text("最小化")
        .text("tray", "最小化到托盘")
        .close_window_with_text("关闭窗口")
        .build()?;
    app.set_menu(
        MenuBuilder::new(app)
            .items(&[&netnexus, &file, &edit, &window])
            .build()?,
    )?;

    let tray_menu = MenuBuilder::new(app)
        .text("show", "显示 NetNexus")
        .text("monitor", "Syslog 消息监控")
        .text("processes", "进程资源管理器")
        .separator()
        .text("exit", "退出 NetNexus")
        .build()?;
    if let Some(icon) = app.default_window_icon() {
        let result = TrayIconBuilder::with_id("netnexus")
            .icon(icon.clone())
            .tooltip("NetNexus")
            .menu(&tray_menu)
            .show_menu_on_left_click(!cfg!(windows))
            .on_tray_icon_event(|tray, event| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    windows::focus_main(tray.app_handle());
                }
            })
            .build(app);
        if let Err(error) = result {
            eprintln!("系统托盘不可用。{error}");
        }
    }
    Ok(())
}

pub fn on_event(app: &AppHandle, event: MenuEvent) {
    match event.id().as_ref() {
        "show" => windows::focus_main(app),
        "tray" => {
            if let Some(main) = app.get_webview_window("main") {
                if app.tray_by_id("netnexus").is_some() {
                    let _ = main.hide();
                } else {
                    let _ = main.minimize();
                }
            }
        }
        "monitor" => windows::show_monitor(app),
        "processes" => windows::show_process_monitor(app),
        "settings" | "about" => {
            windows::focus_main(app);
            if let Some(main) = app.get_webview_window("main") {
                let script = match event.id().as_ref() {
                    "about" => "window.dispatchEvent(new Event('netnexus:open-about'))",
                    _ => "window.dispatchEvent(new Event('netnexus:open-settings'))",
                };
                let _ = main.eval(script);
            }
        }
        "developer" => {
            if let Err(error) = actions::open_developer_tools(app) {
                app.dialog()
                    .message(error.to_string())
                    .title("开发人员选项")
                    .show(|_| {});
            }
        }
        "import" => files::choose(app.clone(), true),
        "export" => files::choose(app.clone(), false),
        "updates" => updates::check(app),
        "exit" => request_exit(app),
        _ => {}
    }
}
