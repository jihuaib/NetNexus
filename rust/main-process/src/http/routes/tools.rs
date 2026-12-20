//! Only operator sessions reach these routes. The owner of a socket is never a request field.
use super::super::middleware::SocketOwner;
use super::{ok, revision, Reply};
use crate::{clients::sockets, App};
use axum::{
    extract::{DefaultBodyLimit, Query, State},
    http::HeaderMap,
    routing::{get, post, MethodRouter},
    Extension, Json, Router,
};
use netnexus_contracts::{sockets::ACTIONS, Kind};
use netnexus_core::{network, HistoryKind, ToolConfig};
use netnexus_protocol_http::error::bad;
use serde::Deserialize;
use serde_json::Value;

const TOOL_REQUEST_BYTES: usize = 2 * 1024 * 1024;
const CONNECTION_LIST_BYTES: usize = 16 * 1024 * 1024;

fn config(kind: ToolConfig) -> MethodRouter<App> {
    get(move |State(app): State<App>| async move {
        ok(app.runtime.tools.config(kind, None).await?)
    })
    .put(
        move |State(app): State<App>, headers: HeaderMap, Json(input): Json<Value>| async move {
            if input.is_null() {
                return Err(bad("配置内容不能为空".into()));
            }
            let update = (revision(&headers)?, input);
            ok(app.runtime.tools.config(kind, Some(update)).await?)
        },
    )
}

async fn reset_connections(State(app): State<App>, headers: HeaderMap) -> Reply {
    ok(app
        .runtime
        .tools
        .config(
            ToolConfig::Connections,
            Some((revision(&headers)?, Value::Null)),
        )
        .await?)
}

fn history(kind: HistoryKind) -> MethodRouter<App> {
    get(move |State(app): State<App>| async move {
        ok(app.runtime.tools.history(kind, false).await?)
    })
    .delete(move |State(app): State<App>| async move {
        ok(app.runtime.tools.history(kind, true).await?)
    })
}

#[derive(Deserialize)]
struct ParseOptions {
    history: Option<bool>,
}

async fn parse(
    State(app): State<App>,
    Query(options): Query<ParseOptions>,
    Json(input): Json<Value>,
) -> Reply {
    ok(app
        .runtime
        .tools
        .packet(input, options.history.unwrap_or(true))
        .await?)
}

fn socket(kind: Kind, path: &'static str, action: &'static str) -> MethodRouter<App> {
    post(
        move |State(app): State<App>,
              Extension(owner): Extension<SocketOwner>,
              Json(input): Json<Value>| async move {
            if let Some(workers) = &app.endpoint.workers {
                return ok(sockets::request(workers, kind, path, owner.0, input)
                    .await
                    .map_err(|error| bad(error.to_string()))?);
            }
            ok(app
                .runtime
                .sockets
                .request(owner.0, action, input)
                .await
                .map_err(bad)?)
        },
    )
}

async fn snapshot(State(app): State<App>, Extension(owner): Extension<SocketOwner>) -> Reply {
    if let Some(workers) = &app.endpoint.workers {
        return ok(sockets::snapshot(workers, owner.0)
            .await
            .map_err(|error| bad(error.to_string()))?);
    }
    ok(app.runtime.sockets.snapshot(owner.0))
}

pub(super) fn resources() -> Router<App> {
    let mut router = Router::new()
        .route(
            "/tools/strings",
            post(|State(app): State<App>, Json(input)| async move {
                ok(app.runtime.tools.strings(input).await?)
            }),
        )
        .route("/tools/strings/history", history(HistoryKind::Strings))
        .route("/tools/packets", post(parse))
        .route("/tools/packets/history", history(HistoryKind::Packets))
        .route(
            "/tools/tcp-ao/mac",
            post(|State(app): State<App>, Json(input)| async move {
                ok(app.runtime.tools.mac(input).await?)
            }),
        )
        .route("/tools/tcp-ao/state", config(ToolConfig::Calculator))
        .route(
            "/tools/http/request",
            post(|State(app): State<App>, Json(input)| async move {
                ok(app.runtime.tools.http_request(input).await?)
            }),
        )
        .layer(DefaultBodyLimit::max(TOOL_REQUEST_BYTES))
        .route(
            "/tools/http/connections",
            config(ToolConfig::Connections)
                .delete(reset_connections)
                .layer(DefaultBodyLimit::max(CONNECTION_LIST_BYTES)),
        )
        .route("/tools/settings", config(ToolConfig::Settings))
        .route(
            "/tools/ports",
            get(|| async { ok(network::get_listening_ports().await.map_err(bad)?) }),
        )
        .route(
            "/tools/ports/terminate",
            post(|Json(input)| async move { ok(network::kill_process(input).await.map_err(bad)?) }),
        )
        .route(
            "/tools/interfaces",
            get(|| async { ok(network::get_network_info().await.map_err(bad)?) }).post(
                |Json(input)| async move { ok(network::manage_network(input).await.map_err(bad)?) },
            ),
        )
        .route(
            "/tools/routes",
            get(|| async { ok(network::get_routes().await.map_err(bad)?) }).post(
                |Json(input)| async move { ok(network::manage_route(input).await.map_err(bad)?) },
            ),
        )
        .route(
            "/tools/vlans",
            get(|| async { ok(network::get_vlan_interfaces().await.map_err(bad)?) })
                .post(|Json(input)| async move {
                    ok(network::create_vlan_interface(input).await.map_err(bad)?)
                })
                .delete(|Json(input)| async move {
                    ok(network::delete_vlan_interface(input).await.map_err(bad)?)
                }),
        )
        .route("/tools/sockets", get(snapshot));
    for (kind, path, action) in ACTIONS {
        let mut route = socket(kind, path, action);
        if matches!(action, "tcpSend" | "udpSend") {
            route = route.layer(DefaultBodyLimit::max(TOOL_REQUEST_BYTES));
        }
        router = router.route(path, route);
    }
    router
}
