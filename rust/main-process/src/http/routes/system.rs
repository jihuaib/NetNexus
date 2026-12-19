use super::{ok, Reply};
use crate::main_process::App;
use axum::{extract::State, Extension, Json};
use netnexus_protocol_http::error::{failure, unauthorized};
use netnexus_security::Role;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
pub(super) struct Login {
    code: String,
}

pub(super) async fn session(State(app): State<App>, Json(request): Json<Login>) -> Reply {
    let token = app
        .endpoint
        .access
        .lock()
        .unwrap()
        .exchange(&request.code)
        .ok_or_else(unauthorized)?;
    ok(json!({"token":token}))
}

pub(super) async fn status(State(app): State<App>, Extension(role): Extension<Role>) -> Reply {
    ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "instanceId": app.endpoint.instance.to_string(),
        "mode": if app.endpoint.desktop { "desktop" } else { "server" },
        "tcpAuthentication": cfg!(target_os="linux"),
        "transferRoot": if role == Role::Operator { app.runtime.transfers.server_root() } else { None },
        "modules": ["ftp", "tftp", "tools", "syslog", "bgp", "bmp", "bmp-sample", "processes", "external-access"]
    }))
}

pub(super) async fn processes(State(app): State<App>) -> Reply {
    let workers = app.runtime.worker_pids();
    ok(app
        .endpoint
        .processes
        .snapshot(workers)
        .await
        .map_err(failure)?)
}

pub(super) async fn preferences(State(app): State<App>) -> Reply {
    ok(json!({"theme":app.runtime.settings.lock().await.theme}))
}

#[derive(Deserialize)]
pub(super) struct Prefs {
    theme: String,
}

pub(super) async fn save_preferences(State(app): State<App>, Json(update): Json<Prefs>) -> Reply {
    let theme = app.runtime.settings.set_theme(update.theme).await?;
    ok(json!({"theme":theme}))
}
