use super::{ok, revision, Reply};
use crate::main_process::App;
use axum::{
    extract::State,
    http::HeaderMap,
    routing::{get, post, MethodRouter},
    Json, Router,
};
use netnexus_core::{FtpUser, FtpUserChange, Transfer};
use netnexus_protocol_http::error::{bad, failure};
use serde::Deserialize;
use serde_json::{json, Value};

pub(super) fn resources() -> Router<App> {
    Router::new()
        .route("/transfers/directory", post(directory))
        .route("/ftp/config", config(Transfer::Ftp))
        .route("/ftp/runtime", runtime(Transfer::Ftp))
        .route("/ftp/users", get(users).put(save_user).delete(delete_user))
        .route("/ftp/settings", get(settings).put(save_settings))
        .route("/ftp/clients", get(clients))
        .route("/tftp/config", config(Transfer::Tftp))
        .route("/tftp/runtime", runtime(Transfer::Tftp))
        .route("/tftp/transfers", get(history).delete(clear_history))
}

async fn directory(State(app): State<App>) -> Reply {
    let transfers = &app.runtime.transfers;
    let selected = if let Some(base) = transfers.server_root() {
        Some(base.to_owned())
    } else {
        let picker = app
            .endpoint
            .picker
            .clone()
            .ok_or_else(|| bad("无法使用系统目录选择器".into()))?;
        let runtime = app.runtime.clone();
        tokio::task::spawn_blocking(move || {
            picker()?
                .map(|p| runtime.transfers.select_directory(p))
                .transpose()
        })
        .await
        .map_err(failure)?
        .map_err(|e| bad(e.to_string()))?
    };
    ok(json!({"filePaths": selected.into_iter().collect::<Vec<_>>()}))
}

fn config(protocol: Transfer) -> MethodRouter<App> {
    get(move |State(app): State<App>| async move {
        ok(app.runtime.transfer_config(protocol).await)
    })
    .put(
        move |State(app): State<App>, headers: HeaderMap, Json(config): Json<Value>| async move {
            ok(app.runtime.save_transfer_config(protocol, revision(&headers)?, config).await?)
        },
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transition {
    running: bool,
    revision: u64,
    user: Option<FtpUser>,
}

fn runtime(protocol: Transfer) -> MethodRouter<App> {
    get(move |State(app): State<App>| async move {
        ok(app.runtime.transfer_runtime(protocol).await)
    })
    .put(
        move |State(app): State<App>, Json(req): Json<Transition>| async move {
            ok(app.runtime.set_transfer_running(protocol, req.revision, req.running, req.user).await?)
        },
    )
}

async fn users(State(app): State<App>) -> Reply {
    ok(app.runtime.ftp_users().await?)
}

async fn save_user(State(app): State<App>, headers: HeaderMap, Json(user): Json<FtpUser>) -> Reply {
    ok(app
        .runtime
        .change_ftp_users(revision(&headers)?, FtpUserChange::Save(user))
        .await?)
}

#[derive(Deserialize)]
struct Delete {
    username: String,
}

async fn delete_user(
    State(app): State<App>,
    headers: HeaderMap,
    Json(user): Json<Delete>,
) -> Reply {
    ok(app
        .runtime
        .change_ftp_users(revision(&headers)?, FtpUserChange::Delete(user.username))
        .await?)
}

fn limit(users: Value) -> Reply {
    ok(json!({"config":{"maxFtpUser":users["maxFtpUser"]},"revision":users["revision"]}))
}

async fn settings(State(app): State<App>) -> Reply {
    limit(app.runtime.ftp_users().await?)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Limit {
    max_ftp_user: usize,
}

async fn save_settings(
    State(app): State<App>,
    headers: HeaderMap,
    Json(settings): Json<Limit>,
) -> Reply {
    limit(
        app.runtime
            .change_ftp_users(
                revision(&headers)?,
                FtpUserChange::Limit(settings.max_ftp_user),
            )
            .await?,
    )
}

async fn clients(State(app): State<App>) -> Reply {
    ok(app.runtime.transfers.clients().await)
}

async fn history(State(app): State<App>) -> Reply {
    ok(app.runtime.transfers.history().await)
}

async fn clear_history(State(app): State<App>) -> Reply {
    app.runtime.transfers.clear_history().await;
    ok(Value::Null)
}
