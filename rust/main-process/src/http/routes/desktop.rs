//! Shared build information and operator-only desktop settings.
use crate::{App, DesktopActions, WiresharkAction};
use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use netnexus_protocol_http::{
    error::{bad, failure, forbidden, Error},
    ok, Reply,
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

const VERSION: &str = env!("CARGO_PKG_VERSION");

pub(super) fn resources(desktop: bool) -> Router<App> {
    let router = Router::new().route("/about", get(about));
    if !desktop {
        return router;
    }
    router
        .route("/desktop/developer-options", post(developer_options))
        .route("/desktop/changelog", get(changelog).put(mark_seen))
        .route(
            "/desktop/wireshark",
            get(|app| plugin(app, WiresharkAction::Status))
                .put(|app| plugin(app, WiresharkAction::Install))
                .delete(|app| plugin(app, WiresharkAction::Uninstall)),
        )
        .route(
            "/desktop/wireshark/directory",
            post(|app| plugin(app, WiresharkAction::OpenDirectory)),
        )
}

async fn about(State(app): State<App>) -> Reply {
    ok(json!({
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "debug": cfg!(debug_assertions),
        "rustc": env!("NETNEXUS_RUSTC"),
        "webview": app.endpoint.actions.get().map(|actions| actions.webview_info()),
    }))
}

fn actions(app: &App) -> Result<&Arc<dyn DesktopActions>, Error> {
    app.endpoint.actions.get().ok_or_else(forbidden)
}

async fn developer_options(State(app): State<App>) -> Reply {
    actions(&app)?
        .open_developer_tools()
        .map_err(|e| bad(e.to_string()))?;
    ok(())
}

async fn plugin(State(app): State<App>, action: WiresharkAction) -> Reply {
    let native = actions(&app)?.clone();
    let status = tokio::task::spawn_blocking(move || native.wireshark(action))
        .await
        .map_err(failure)?
        .map_err(|e| bad(e.to_string()))?;
    ok(status)
}

async fn changelog(State(app): State<App>) -> Reply {
    let seen = app.runtime.settings.changelog_seen(VERSION).await;
    ok(json!({ "version": VERSION, "shouldShow": !seen }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Seen {
    version: String,
}

async fn mark_seen(State(app): State<App>, Json(body): Json<Seen>) -> Reply {
    if body.version != VERSION {
        return Err(bad("只能标记当前版本的更新日志".into()));
    }
    app.runtime.settings.mark_changelog_seen(VERSION).await?;
    ok(())
}
