//! The process pipe carries only management calls. Tonic owns the user-selected
//! listener and all outbound HTTP/2 channels in this worker.
use anyhow::Context;
use axum::{
    extract::{DefaultBodyLimit, State},
    routing::post,
    Json, Router,
};
use netnexus_contracts::{
    grpc::{RESOURCES, UPLOAD_BYTES},
    process::DATA_DIR,
};
use netnexus_grpc::Grpc;
use serde_json::Value;
use std::sync::Arc;

pub(super) async fn serve(loopback: bool) -> anyhow::Result<()> {
    let directory = std::env::var_os(DATA_DIR).context("缺少 gRPC 数据目录")?;
    let worker = Arc::new(Grpc::open(directory.into(), loopback).await?);
    let mut router = Router::new();
    for resource in RESOURCES {
        router = router.route(
            &resource.worker_path(),
            post(
                move |State(grpc): State<Arc<Grpc>>, Json(input): Json<Value>| async move {
                    Json(grpc.execute(resource.op, input).await)
                },
            )
            .layer(DefaultBodyLimit::max(UPLOAD_BYTES)),
        );
    }
    super::serve(router.with_state(worker.clone()), worker.subscribe()).await;
    worker.shutdown().await;
    Ok(())
}
