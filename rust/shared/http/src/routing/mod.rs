//! One management API for embedded hosts and dedicated BGP and BMP workers.
//! Only named JSON fields are accepted, never a caller-specified command or path.
mod bgp;
pub mod bmp;

use super::{
    error::{bad, forbidden},
    ok, revision,
};
use axum::{
    extract::{DefaultBodyLimit, State},
    http::HeaderMap,
    routing::{get, post, MethodRouter},
    Extension, Json, Router,
};
pub use bgp::write_export;
use netnexus_routing::{
    Protocol::{self, Bgp, Bmp},
    Routing,
};
use netnexus_security::Role;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

const ROUTING_REQUEST_BYTES: usize = 2 * 1024 * 1024;

pub fn handlers() -> Router<Arc<Routing>> {
    Router::new()
        .nest("/bgp", bgp::resources())
        .nest("/bmp", bmp::resources())
        .layer(DefaultBodyLimit::max(ROUTING_REQUEST_BYTES))
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct Transition {
    pub running: bool,
    pub revision: u64,
}

// Only the private parent pipe may supply document revisions.
#[derive(Deserialize, Serialize)]
pub struct WorkerTransition {
    pub change: Transition,
    pub revisions: Option<netnexus_routing::RoutingRevisions>,
}

fn runtime(protocol: Protocol) -> MethodRouter<Arc<Routing>> {
    get(move |State(routing): State<Arc<Routing>>| async move {
        let method = match protocol {
            Bgp => "getRuntime",
            Bmp => "getRuntimeState",
        };
        ok(routing.request(protocol, method, vec![]).await?)
    })
    .put(
        move |State(routing): State<Arc<Routing>>, Json(req): Json<Transition>| async move {
            ok(routing
                .set_running(protocol, req.running, req.revision)
                .await?)
        },
    )
}

fn config(protocol: Protocol, name: &'static str) -> MethodRouter<Arc<Routing>> {
    get(move |State(routing): State<Arc<Routing>>| async move {
        ok(routing.config(protocol, name.into(), None).await?)
    })
    .put(
        move |State(routing): State<Arc<Routing>>,
              headers: HeaderMap,
              Json(config): Json<Value>| async move {
            let revision = revision(&headers)?;
            ok(routing
                .config(protocol, name.into(), Some((revision, config)))
                .await?)
        },
    )
}

fn read(protocol: Protocol, method: &'static str) -> MethodRouter<Arc<Routing>> {
    get(move |State(routing): State<Arc<Routing>>| async move {
        ok(routing.request(protocol, method, vec![]).await?)
    })
}

fn database(
    protocol: Protocol,
    info: &'static str,
    delete: &'static str,
) -> MethodRouter<Arc<Routing>> {
    read(protocol, info).delete(move |State(routing): State<Arc<Routing>>| async move {
        ok(routing.request(protocol, delete, vec![]).await?)
    })
}

fn action(protocol: Protocol, method: &'static str) -> MethodRouter<Arc<Routing>> {
    post(
        move |State(routing): State<Arc<Routing>>, Json(body): Json<Value>| async move {
            if !body.is_object() {
                return Err(bad("请求必须为对象".into()));
            }
            ok(routing.request(protocol, method, vec![body]).await?)
        },
    )
}

fn query(
    protocol: Protocol,
    method: &'static str,
    fields: &'static [&'static str],
) -> MethodRouter<Arc<Routing>> {
    post(
        move |State(routing): State<Arc<Routing>>,
              Extension(role): Extension<Role>,
              Json(mut body): Json<Value>| async move {
            let object = body
                .as_object_mut()
                .ok_or_else(|| bad("请求必须为对象".into()))?;
            let mut args: Vec<Value> = fields
                .iter()
                .map(|field| object.remove(*field).unwrap_or_default())
                .collect();
            if let Role::BmpMonitor(key) = role {
                // The grant determines the client, even if a nested descriptor is forged.
                if method == "getClient" {
                    if args[0] != key {
                        return Err(forbidden());
                    }
                } else {
                    let client = routing
                        .request(Bmp, "getClient", vec![Value::String(key.clone())])
                        .await?;
                    if client["clientKey"] != key {
                        return Err(forbidden());
                    }
                    args[0] = client;
                }
            }
            if method == "importRouteViewsData"
                && !(args[0]["base64"].is_string()
                    || args[0].as_str().is_some_and(|s| s.starts_with("builtin:")))
            {
                return Err(bad("请上传 MRT 文件或选择内置样例".into()));
            }
            ok(routing.request(protocol, method, args).await?)
        },
    )
}
