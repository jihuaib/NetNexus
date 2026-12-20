//! One authenticated HTTP surface for both the browser and desktop.
use super::{bad, ok, Reply};
use crate::App;
use axum::{
    extract::{DefaultBodyLimit, State},
    routing::{delete, get, post, put},
    Json, Router,
};
use netnexus_contracts::{
    grpc::{Resource, Verb, RESOURCES, UPLOAD_BYTES},
    Error,
};
use netnexus_protocol_http::error::failure;
use serde_json::{json, Value};

pub(super) fn resources() -> Router<App> {
    let mut router = Router::new();
    for &res in RESOURCES {
        let read = move |State(app): State<App>| perform(app, res, json!({}));
        let write =
            move |State(app): State<App>, Json(input): Json<Value>| perform(app, res, input);
        let method = match res.verb {
            Verb::Get => get(read),
            Verb::Delete => delete(read),
            Verb::Put => put(write),
            Verb::Post => post(write),
        };
        router = router.route(res.path, method.layer(DefaultBodyLimit::max(UPLOAD_BYTES)));
    }
    router
}

async fn perform(app: App, res: Resource, mut input: Value) -> Reply {
    if !input.is_object() {
        return Err(bad("gRPC 请求必须是对象".into()));
    }
    let native = app.endpoint.desktop && res.op == "exportProtoProject";
    if native {
        input["archive"] = json!(false);
    }
    let runtime = app.runtime.clone();
    let mut reply = tokio::spawn(async move { runtime.grpc.request(res, input).await })
        .await
        .map_err(failure)?
        .map_err(|e| match e.downcast::<Error>() {
            Ok(err) => err.into(),
            Err(e) => bad(e.to_string()),
        })?;
    if native && reply["status"] == "success" {
        let picker = app
            .endpoint
            .picker
            .clone()
            .ok_or_else(|| bad("无法使用系统目录选择器".into()))?;
        let data = reply["data"].take();
        let result = tokio::task::spawn_blocking(move || {
            let Some(parent) = picker()? else {
                return Ok(json!({"canceled":true}));
            };
            netnexus_grpc::workspace::export_directory(&parent, data)
        })
        .await
        .map_err(failure)?
        .map_err(|e| bad(e.to_string()))?;
        return ok(result);
    }
    Ok(Json(reply))
}
