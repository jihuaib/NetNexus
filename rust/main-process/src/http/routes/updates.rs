//! The desktop operator may request a native confirmation. Only the shell can
//! select the artifact, verify it and approve installation.
use crate::{App, DesktopUpdater, UpdatePreferences};
use axum::{
    extract::State,
    http::HeaderMap,
    routing::{get, post},
    Json, Router,
};
use netnexus_protocol_http::{
    error::{bad, forbidden, Error},
    ok, revision, Reply,
};
use serde_json::json;

pub(super) fn resources(desktop: bool) -> Router<App> {
    if !desktop {
        return Router::new();
    }
    Router::new()
        .route("/desktop/updates", get(status).put(save))
        .route("/desktop/updates/check", post(check))
        .route("/desktop/updates/download", post(download))
        .route("/desktop/updates/request-install", post(request_install))
}

fn updater(app: &App) -> Result<&dyn DesktopUpdater, Error> {
    app.endpoint
        .updater
        .get()
        .map(Box::as_ref)
        .ok_or_else(forbidden)
}

async fn status(State(app): State<App>) -> Reply {
    let (revision, prefs) = app.runtime.settings.update_preferences().await;
    let native = updater(&app)?;
    let state = native.status();
    let enabled = state.disabled_reason.is_none();
    let progress = native.subscribe().map(|rx| rx.borrow().clone());
    ok(json!({
        "automaticUpdatesSupported": enabled,
        "message": state.disabled_reason.unwrap_or_default(),
        "statusText": state.text,
        "busy": state.busy,
        "progress": progress,
        "revision": revision,
        "autoCheckOnStartup": enabled && prefs.auto_check_on_startup,
        "autoDownload": enabled && prefs.auto_download,
    }))
}

async fn save(
    State(app): State<App>,
    headers: HeaderMap,
    Json(prefs): Json<UpdatePreferences>,
) -> Reply {
    if updater(&app)?.status().disabled_reason.is_some() {
        return Err(forbidden());
    }
    app.runtime
        .settings
        .set_update_preferences(revision(&headers)?, prefs)
        .await?;
    status(State(app)).await
}

async fn check(State(app): State<App>) -> Reply {
    updater(&app)?.check();
    status(State(app)).await
}

async fn download(State(app): State<App>) -> Reply {
    updater(&app)?.download().map_err(|e| bad(e.to_string()))?;
    status(State(app)).await
}

async fn request_install(State(app): State<App>) -> Reply {
    updater(&app)?
        .request_install()
        .map_err(|e| bad(e.to_string()))?;
    status(State(app)).await
}
