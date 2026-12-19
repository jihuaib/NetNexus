//! Apply the host's grants, select a worker, and keep native file handling
//! in the desktop process. Embedded hosts use the same routing handlers locally.
use crate::main_process::{clients::Workers, App};
use axum::{
    body::{to_bytes, Body},
    extract::{FromRequest, OriginalUri, Request, State},
    http::{header, Method},
    middleware::{from_fn_with_state, Next},
    response::{IntoResponse, Response},
    Extension, Json, Router,
};
use futures_util::StreamExt;
use netnexus_contracts::Kind;
use netnexus_core::{Protocol, Routing};
use netnexus_protocol_http::{
    error::{bad, failure, forbidden, Error},
    routing::{bmp::CLIENT_HEADER, handlers, write_export, Transition},
    MrtWriter,
};
use netnexus_security::Role;
use serde_json::Value;
use std::sync::Arc;

const MRT_EXPORT: &str = "/api/v2/bgp/mrt/export";

pub(super) fn resources(app: &App) -> Router<App> {
    let mut router = handlers().with_state(app.runtime.routing.clone());
    if let Some(workers) = &app.endpoint.workers {
        // Match the same resource table before forwarding. No wildcard proxy to
        // private worker endpoints, and no unregistered business operations.
        router = router.route_layer(from_fn_with_state(
            (workers.clone(), app.runtime.routing.clone()),
            forward,
        ));
    }
    if let Some(writer) = &app.endpoint.mrt_writer {
        router = router.layer(Extension(writer.clone()));
    }
    router
}

async fn forward(
    State((workers, local)): State<(Arc<Workers>, Arc<Routing>)>,
    Extension(role): Extension<Role>,
    writer: Option<Extension<MrtWriter>>,
    OriginalUri(uri): OriginalUri,
    req: Request,
    next: Next,
) -> Result<Response, Error> {
    let (protocol, kind) = if uri.path().starts_with("/api/v2/bgp/") {
        (Protocol::Bgp, Kind::Bgp)
    } else if uri.path().starts_with("/api/v2/bmp/") {
        (Protocol::Bmp, Kind::Bmp)
    } else {
        return Err(forbidden());
    };
    if req.method() == Method::PUT && uri.path() == kind.runtime_path() {
        if role != Role::Operator {
            return Err(forbidden());
        }
        let change = match Json::<Transition>::from_request(req, &()).await {
            Ok(Json(change)) => change,
            Err(rejection) => return Ok(rejection.into_response()),
        };
        return workers
            .set_routing(protocol, local, change)
            .await
            .map(IntoResponse::into_response);
    }

    let live = workers.routing_owner(protocol, &local).await?;
    if *live && req.method() == Method::DELETE && uri.path().ends_with("/database") {
        return Err(bad(format!("请先停止 {} 服务再删除数据库", kind.label())));
    }
    if !*live {
        // Keep the lease during file maintenance even if the caller disconnects.
        // A subsequent start waits for every settings write and deletion to finish.
        return tokio::spawn(async move {
            let _lease = live;
            next.run(req).await
        })
        .await
        .map_err(failure);
    }

    // Construct a fresh request. Never relay the operator token, a supplied
    // client identity, hop-by-hop headers or the caller's host to the pipe.
    let (parts, body) = req.into_parts();
    let mut request = axum::http::Request::builder()
        .method(parts.method.clone())
        .uri(uri.path_and_query().ok_or_else(forbidden)?.as_str());
    for header in [header::CONTENT_TYPE, header::IF_MATCH] {
        if let Some(value) = parts.headers.get(&header) {
            request = request.header(header, value);
        }
    }
    match role {
        Role::Operator => {}
        Role::BmpMonitor(key) if uri.path().starts_with("/api/v2/bmp/monitor/") => {
            request = request.header(CLIENT_HEADER, key);
        }
        _ => return Err(forbidden()),
    }
    // The child uses the same Json extractors and route-specific limits. Stream
    // imports over the pipe without retaining a second copy in the HTTP host.
    let body = match parts.method {
        Method::POST | Method::PUT => body,
        _ => Body::empty(),
    };
    let response = workers
        .get(kind)
        .request(request.body(body).map_err(failure)?)
        .await
        .map_err(failure)?;
    if uri.path() == MRT_EXPORT && response.status().is_success() {
        if let Some(Extension(writer)) = writer {
            // A 64 MiB MRT file expands to just over 85 MiB in the JSON envelope.
            let bytes = to_bytes(response.into_body(), 86 * 1024 * 1024)
                .await
                .map_err(failure)?;
            drop(live);
            return Ok(write_export(writer, move || {
                let mut result: Value = serde_json::from_slice(&bytes)?;
                Ok(result["data"].take())
            })
            .await?
            .into_response());
        }
    }
    // Headers can arrive well before the last HTTP/2 frame. Keep the worker
    // alive until the body has drained or the caller drops the response.
    Ok(response.map(|body| {
        let chunks = body.into_data_stream();
        Body::from_stream(chunks.map(move |chunk| {
            let _lease = &live;
            chunk
        }))
    }))
}
