//! Only the authenticated operator can change the external listener.
use crate::main_process::App;
use axum::{extract::State, http::HeaderMap, routing::get, Json, Router};
use netnexus_protocol_http::{ok, revision, Reply};
use serde_json::Value;

pub(super) fn resources() -> Router<App> {
    Router::new()
        .route("/external-access/config", get(config).put(update))
        .route("/external-access/runtime", get(status))
}

async fn config(State(app): State<App>) -> Reply {
    ok(app.endpoint.external.config().await)
}

async fn status(State(app): State<App>) -> Reply {
    ok(app.endpoint.external.status().await)
}

async fn update(State(app): State<App>, headers: HeaderMap, Json(input): Json<Value>) -> Reply {
    ok(app
        .endpoint
        .external
        .update(revision(&headers)?, input)
        .await?)
}
