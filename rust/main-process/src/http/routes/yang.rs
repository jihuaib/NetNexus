//! Public loopback resources. Never accept paths to read on the host. Browser and
//! WebView selections provide file contents, including for private keys.
use super::{bad, Reply};
use crate::App;
use axum::{
    extract::{DefaultBodyLimit, State},
    routing::{get, post},
    Extension, Json, Router,
};
use netnexus_contracts::yang::{Resource, RESOURCES};
use netnexus_protocol_http::error::{failure, forbidden};
use netnexus_security::Role;
use serde_json::{json, Value};

pub(super) fn resources() -> Router<App> {
    let mut router = Router::new().route(
        "/yang/licenses",
        get(|| async { super::ok(netnexus_yang::notices()) }),
    );
    for &res in RESOURCES {
        let method = if res.read() {
            get(
                move |State(app): State<App>,
                      Extension(role): Extension<Role>,
                      Extension(owner): Extension<uuid::Uuid>| {
                    perform(app, role, owner, res, json!({}))
                },
            )
        } else {
            post(
                move |State(app): State<App>,
                      Extension(role): Extension<Role>,
                      Extension(owner): Extension<uuid::Uuid>,
                      Json(data): Json<Value>| perform(app, role, owner, res, data),
            )
        };
        router = router.route(res.path, method.layer(DefaultBodyLimit::max(res.limit)));
    }
    router
}

async fn perform(app: App, role: Role, owner: uuid::Uuid, res: Resource, mut data: Value) -> Reply {
    if !data.is_object() {
        return Err(bad("无效请求".into()));
    }
    if matches!(res.operation, "importFiles" | "importDirectory") {
        let Some(files) = data["files"].as_array() else {
            return Err(bad("请选择 YANG 文件".into()));
        };
        if files.iter().any(|item| {
            !item["source"].is_string()
                || item["filePath"].as_str().is_none_or(|name| {
                    name.is_empty()
                        || name.contains(['\\', ':', '\0'])
                        || name.split('/').any(|s| matches!(s, ".." | "." | ""))
                })
        }) {
            return Err(bad("YANG 文件名或内容无效".into()));
        }
        data.as_object_mut()
            .unwrap()
            .retain(|key, _| matches!(key.as_str(), "profileId" | "files" | "workspaceGeneration"));
    }
    let context = match role {
        Role::YangEdit(route) => Some(crate::yang_edit_context(&route).ok_or_else(forbidden)?),
        _ => None,
    };
    if let Some(context) = &context {
        if data["profileId"].is_string() && data["profileId"] != context.profile {
            return Err(forbidden());
        }
        if data["compileId"].is_string() && data["compileId"] != context.compile {
            return Err(forbidden());
        }
        data["profileId"] = json!(context.profile);
        if matches!(res.operation, "executeOperation" | "sendRpc") {
            data["editorCompileId"] = json!(context.compile);
        }
        if res.path.starts_with("/yang/") && res.operation != "getWorkspace" {
            data["compileId"] = json!(context.compile);
        }
    }
    // A local cancel must not interrupt a request made by another grant.
    let operation_id = data["operationId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if matches!(
        res.operation,
        "executeOperation" | "sendRpc" | "cancelOperation"
    ) {
        if let Some(id) = &operation_id {
            data["operationId"] = json!(format!("{owner}:{id}"));
        }
    }
    let name = data["suggestedName"]
        .as_str()
        .filter(|name| {
            name.len() < 240
                && name.ends_with(".xml")
                && !name.contains(['/', '\\', ':'])
                && !name.chars().any(char::is_control)
        })
        .unwrap_or("netconf-reply.xml")
        .to_owned();
    let dialogs = app.endpoint.yang_dialogs.clone();
    let mut result = tokio::spawn(async move {
        app.runtime
            .yang
            .request(res, data, context.as_ref().map(|v| v.profile.as_str()))
            .await
    })
    .await
    .map_err(failure)?
    .map_err(|e| bad(e.to_string()))?;
    if result["status"] == "success" {
        if res.operation == "cancelOperation" {
            result["data"]["operationId"] = json!(operation_id);
        }
        if let Some(dialogs) = dialogs {
            match res.operation {
                "requestNotificationAction" => (dialogs.focus)(),
                "saveRpcReply" => {
                    let Value::String(xml) = result["data"]["content"].take() else {
                        return Err(bad("响应内容为空".into()));
                    };
                    let saved = tokio::task::spawn_blocking(move || (dialogs.save)(&name, &xml))
                        .await
                        .map_err(failure)?
                        .map_err(|e| bad(e.to_string()))?;
                    return super::ok(json!({"canceled":!saved}));
                }
                _ => {}
            }
        }
    }
    Ok(Json(result))
}
