use super::pipe;
use crate::shared::{
    error::{bad, Error},
    process::SYSLOG_MESSAGES,
    Kind,
};
use axum::extract::{Path, Query};
use axum::{extract::State, routing::get, Json, Router};
use netnexus_syslog::Syslog;
use serde_json::Value;
use std::sync::Arc;

pub(super) async fn serve(loopback: bool) {
    let server = Arc::new(if loopback {
        Syslog::loopback()
    } else {
        Syslog::new()
    });
    let router = Router::new()
        .route(
            &Kind::Syslog.runtime_path(),
            get(|State(s): State<Arc<Syslog>>| async move { Json(s.snapshot().await) })
                .put(|State(s): State<Arc<Syslog>>, Json(config)| async move {
                    s.start(config).await.map_err(bad)?;
                    Ok::<_, Error>(Json(s.snapshot().await))
                })
                .delete(|State(s): State<Arc<Syslog>>| async move {
                    s.stop().await.map_err(bad)?;
                    Ok::<_, Error>(Json(s.snapshot().await))
                }),
        )
        .route(
            SYSLOG_MESSAGES,
            get(
                |State(s): State<Arc<Syslog>>, Query(query): Query<Value>| async move {
                    Json(s.list(query).await)
                },
            )
            .delete(|State(s): State<Arc<Syslog>>| async move { Json(s.clear().await) }),
        )
        .route(
            &format!("{SYSLOG_MESSAGES}/{{id}}"),
            get(
                |State(s): State<Arc<Syslog>>, Path(id): Path<u64>| async move {
                    Json(s.detail(id).await)
                },
            ),
        )
        .with_state(server.clone());
    pipe::serve(router, server.subscribe()).await;
    let _ = server.stop().await;
}
