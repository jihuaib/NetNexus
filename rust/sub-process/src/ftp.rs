use super::open_transfer_root;
use axum::{extract::State, routing::get, Json, Router};
use netnexus_contracts::{process::FTP_CLIENTS, FtpUser, Kind};
use netnexus_ftp::{Ftp, User};
use netnexus_protocol_http::error::{bad, Error};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

#[derive(Deserialize)]
struct Login {
    config: netnexus_ftp::Config,
    user: FtpUser,
}

async fn start_ftp(
    State(server): State<Arc<Ftp>>,
    Json(login): Json<Login>,
) -> Result<Json<Value>, Error> {
    let user = login.user;
    let root = open_transfer_root(&user.root_dir).await?;
    let account = User {
        username: user.username,
        password: user.password,
        root_dir: user.root_dir,
    };
    server
        .start_in(login.config, account, root)
        .await
        .map_err(bad)?;
    Ok(Json(server.snapshot().await))
}

pub(super) async fn serve(loopback: bool) {
    let server = Arc::new(Ftp::new(loopback));
    let router = Router::new()
        .route(
            &Kind::Ftp.runtime_path(),
            get(|State(s): State<Arc<Ftp>>| async move { Json(s.snapshot().await) })
                .put(start_ftp)
                .delete(|State(s): State<Arc<Ftp>>| async move {
                    s.stop().await.map_err(bad)?;
                    Ok::<_, Error>(Json(s.snapshot().await))
                }),
        )
        .route(
            FTP_CLIENTS,
            get(|State(s): State<Arc<Ftp>>| async move { Json(s.clients().await) }),
        )
        .with_state(server.clone());
    netnexus_transport::server::serve(router, server.subscribe()).await;
    let _ = server.stop().await;
}
