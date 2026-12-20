//! Private, inherited HTTP/2 resources. The upload path and kernel credentials
//! can only be supplied by the process host.
use anyhow::Context;
use axum::{
    extract::{DefaultBodyLimit, State},
    routing::{get, post},
    Json, Router,
};
use netnexus_contracts::{process::DATA_DIR, Kind};
use netnexus_protocol_http::error::{bad, Error};
use netnexus_rpki::{Operation, Server, RECORD_REQUEST_BYTES};
use serde_json::Value;
use std::{path::PathBuf, sync::Arc};

type Listener = State<Arc<Server>>;

async fn start(State(server): Listener, Json(input): Json<Value>) -> Result<Json<Value>, Error> {
    server.start(input).await.map_err(bad)?;
    Ok(Json(server.snapshot().await))
}

pub(super) async fn serve(loopback: bool) -> anyhow::Result<()> {
    let directory = PathBuf::from(std::env::var_os(DATA_DIR).context("缺少 RPKI 数据目录")?);
    let server = Arc::new(Server::new(&directory, loopback));
    let mut router = Router::new().route(
        &Kind::Rpki.runtime_path(),
        get(|State(s): Listener| async move { Json(s.snapshot().await) })
            .put(start)
            .delete(|State(s): Listener| async move {
                s.stop().await;
                Json(s.snapshot().await)
            }),
    );
    for op in Operation::ALL {
        router = router.route(
            &op.path(),
            post(
                move |State(s): Listener, Json(input): Json<Value>| async move {
                    s.perform(op, input).await.map(Json).map_err(bad)
                },
            )
            .layer(DefaultBodyLimit::max(RECORD_REQUEST_BYTES)),
        );
    }
    super::serve(router.with_state(server.clone()), server.subscribe()).await;
    server.stop().await;
    Ok(())
}
