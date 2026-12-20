//! One TCP or UDP child, with a separate socket and event stream for each operator.
use axum::{
    extract::{Path, State},
    routing::{get, post},
    Json, Router,
};
use netnexus_contracts::{
    sockets::{owner_path, ACTIONS, RUNNING, SNAPSHOT},
    Kind,
};
use netnexus_protocol_http::error::bad;
use netnexus_socket_tools::SocketTools;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::broadcast;

const SOCKET_EVENT_CAPACITY: usize = 128;

pub(super) async fn serve(kind: Kind, generation: u64) {
    let (tx, rx) = broadcast::channel(SOCKET_EVENT_CAPACITY);
    let state = Arc::new(SocketTools::with_events(generation, move |owner, frame| {
        let _ = tx.send(json!({"owner":owner.to_string(),"frame":frame}));
    }));
    super::serve(resources(kind, state.clone()), rx).await;
    state.shutdown().await;
}

fn resources(kind: Kind, sockets: Arc<SocketTools>) -> Router {
    let mut router = Router::new()
        .route(
            RUNNING,
            get(|State(sockets): State<Arc<SocketTools>>| async move { Json(sockets.running()) }),
        )
        .route(
            &format!("{SNAPSHOT}/{{owner}}"),
            get(
                |State(sockets): State<Arc<SocketTools>>, Path(owner): Path<u128>| async move {
                    Json(sockets.snapshot(owner))
                },
            ),
        );
    for (protocol, path, action) in ACTIONS {
        if protocol == kind {
            router = router.route(
                &owner_path(path, "{owner}"),
                post(
                    move |State(sockets): State<Arc<SocketTools>>,
                          Path(owner): Path<u128>,
                          Json(input): Json<Value>| async move {
                        sockets
                            .request(owner, action, input)
                            .await
                            .map(Json)
                            .map_err(bad)
                    },
                ),
            );
        }
    }
    router.with_state(sockets)
}
