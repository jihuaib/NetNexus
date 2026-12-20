//! YANG and NETCONF share a worker. Only the parent can supply its data directory.
use anyhow::Context;
use axum::{
    extract::{DefaultBodyLimit, State},
    routing::post,
    Json, Router,
};
use netnexus_contracts::{process::DATA_DIR, yang::RESOURCES};
use netnexus_yang::Yang;
use serde_json::Value;
use std::sync::Arc;

pub(super) async fn serve() -> anyhow::Result<()> {
    let directory = std::env::var_os(DATA_DIR).context("缺少 YANG 数据目录")?;
    let worker = Arc::new(Yang::new(directory.into()));
    let mut router = Router::new();
    for resource in RESOURCES {
        router = router.route(
            &resource.worker_path(),
            post(
                move |State(runtime): State<Arc<Yang>>, Json(input): Json<Value>| async move {
                    Json(runtime.perform(resource.operation, input).await)
                },
            )
            .layer(DefaultBodyLimit::max(resource.limit)),
        );
    }
    tokio::select! {
        _ = worker.refresh_sessions()=>{},
        _ = super::serve(router.with_state(worker.clone()),worker.subscribe())=>{},
    }
    Ok(())
}
