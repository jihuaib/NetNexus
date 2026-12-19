use super::open_transfer_root;
use axum::{extract::State, routing::get, Json, Router};
use netnexus_contracts::{process::TFTP_TRANSFERS, Kind};
use netnexus_protocol_http::error::{bad, Error};
use netnexus_tftp::Tftp;
use serde_json::Value;
use std::sync::Arc;

async fn start_tftp(
    State(server): State<Arc<Tftp>>,
    Json(config): Json<netnexus_tftp::Config>,
) -> Result<Json<Value>, Error> {
    let root = open_transfer_root(&config.root_dir).await?;
    server.start_in(config, root).await.map_err(bad)?;
    Ok(Json(server.snapshot().await))
}

pub(super) async fn serve(loopback: bool) {
    let server = Arc::new(Tftp::new(loopback));
    let router = Router::new()
        .route(
            &Kind::Tftp.runtime_path(),
            get(|State(s): State<Arc<Tftp>>| async move { Json(s.snapshot().await) })
                .put(start_tftp)
                .delete(|State(s): State<Arc<Tftp>>| async move {
                    s.stop().await.map_err(bad)?;
                    Ok::<_, Error>(Json(s.snapshot().await))
                }),
        )
        .route(
            TFTP_TRANSFERS,
            get(|State(s): State<Arc<Tftp>>| async move { Json(s.transfers().await) }).delete(
                |State(s): State<Arc<Tftp>>| async move {
                    s.clear().await;
                    Json(())
                },
            ),
        )
        .with_state(server.clone());
    netnexus_transport::server::serve(router, server.subscribe()).await;
    let _ = server.stop().await;
}
