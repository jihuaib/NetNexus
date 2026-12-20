//! Routing worker bootstrap and trusted pipe endpoints. Each worker owns one
//! protocol controller and reports changes to the host over the event stream.
use anyhow::{Context, Result};
use axum::{
    extract::{DefaultBodyLimit, Request, State},
    middleware::{from_fn, Next},
    response::Response,
    routing::{get, post},
    Json, Router,
};
use netnexus_contracts::process::{DATA_DIR, ROUTING_RUNTIME};
use netnexus_protocol_http::{
    error::{forbidden, Error},
    routing::{
        bmp::{read_external, CLIENT_HEADER, EXTERNAL_QUERY},
        handlers, WorkerTransition,
    },
};
use netnexus_routing::{BmpQuery, Protocol, Routing, RoutingRevisions};
use netnexus_security::Role;
use serde_json::{json, Value};
use std::{env, path::PathBuf, sync::Arc};
use tokio::sync::{broadcast, watch};

const EXTERNAL_QUERY_BYTES: usize = 1024 * 1024;

pub(super) async fn serve(protocol: Protocol, generation: u64) -> Result<()> {
    let directory = PathBuf::from(env::var_os(DATA_DIR).context("缺少数据目录")?);
    let (stop, stopping) = watch::channel(false);
    let (tx, rx) = broadcast::channel(netnexus_contracts::process::EVENT_CAPACITY);
    let emit = Arc::new(move |name: &str, data: Value| {
        let _ = tx.send(json!({"type":name,"data":data}));
    });
    let controller = Arc::new(Routing::single(
        protocol,
        &directory,
        emit,
        generation.checked_sub(1).context("无效的进程版本")?,
        stopping,
    )?);
    let router = Router::new()
        .nest("/api/v2", handlers())
        // Registered only on the child pipe. Never forward this private query
        // from the public management router.
        .route(
            EXTERNAL_QUERY,
            post(external_query).layer(DefaultBodyLimit::max(EXTERNAL_QUERY_BYTES)),
        )
        .route_layer(from_fn(worker_role))
        .route(
            ROUTING_RUNTIME,
            get(|State(state): State<Arc<Routing>>| async move {
                Json(json!({"running":state.running().await}))
            })
            .put(
                move |State(state): State<Arc<Routing>>, Json(req): Json<WorkerTransition>| {
                    transition(state, protocol, req)
                },
            ),
        )
        .with_state(controller.clone());
    let router = if protocol == Protocol::Bmp {
        let bmp = controller.clone();
        router.route(
            netnexus_contracts::process::BMP_RELOAD_AO,
            axum::routing::put(move |Json(auth): Json<Value>| async move {
                bmp.request(Protocol::Bmp, "reloadTcpAo", vec![auth])
                    .await
                    .map(Json)
                    .map_err(Error::from)
            }),
        )
    } else {
        router
    };
    super::serve(router, rx).await;
    stop.send_replace(true);
    controller.shutdown().await;
    Ok(())
}

async fn transition(
    state: Arc<Routing>,
    protocol: Protocol,
    req: WorkerTransition,
) -> Result<Json<Option<RoutingRevisions>>, Error> {
    if let Some(revisions) = req.revisions {
        state.restore_revisions(protocol, revisions).await?;
    }
    let change = req.change;
    state
        .set_running(protocol, change.running, change.revision)
        .await?;
    if change.running {
        return Ok(Json(None));
    }
    Ok(Json(Some(
        state.revisions(protocol, change.revision).await?,
    )))
}

async fn external_query(
    State(routing): State<Arc<Routing>>,
    Json((query, input)): Json<(BmpQuery, Value)>,
) -> Result<Json<Value>, Error> {
    read_external(&routing, query, input)
        .await
        .map(Json)
        .map_err(Error::from)
}

// This router runs only on the private parent pipe. The parent stripped all
// caller-supplied headers other than the content type and document revision.
async fn worker_role(mut req: Request, next: Next) -> Result<Response, Error> {
    let role = if let Some(value) = req.headers_mut().remove(CLIENT_HEADER) {
        let key = value.to_str().map_err(|_| forbidden())?;
        Role::BmpMonitor(key.to_owned())
    } else {
        Role::Operator
    };
    req.extensions_mut().insert(role);
    Ok(next.run(req).await)
}
