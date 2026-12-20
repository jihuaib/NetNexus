//! Resources on the private inherited pipe. Only the parent can supply launch data.
use anyhow::Context;
use axum::{
    extract::{DefaultBodyLimit, State},
    routing::{get, post},
    Json, Router,
};
use netnexus_contracts::process::DATA_DIR;
use netnexus_protocol_http::error::{bad, Error};
use netnexus_services::{Lease, Operation, Protocol, Server, SnmpAction};
use serde_json::Value;
use std::sync::Arc;

type Listener = State<Arc<Server>>;
type Reply = Result<Json<Value>, Error>;

async fn start(State(server): Listener, Json(input): Json<Value>) -> Reply {
    server.start(input).await.map_err(bad)?;
    Ok(Json(server.snapshot().await))
}

async fn stop(State(server): Listener) -> Reply {
    server.stop().await.map_err(bad)?;
    Ok(Json(server.snapshot().await))
}

async fn perform(server: Arc<Server>, op: Operation) -> Reply {
    server.perform(op).await.map(Json).map_err(bad)
}

pub(super) async fn serve(protocol: Protocol, loopback: bool) -> anyhow::Result<()> {
    let directory = if protocol == Protocol::Snmp {
        std::env::var_os(DATA_DIR).context("缺少 SNMP 数据目录")?
    } else {
        Default::default()
    };
    let server = Arc::new(Server::new(protocol, loopback, directory.as_ref()));
    let mut router = Router::new().route(
        &protocol.kind().runtime_path(),
        get(|State(s): Listener| async move { Json(s.snapshot().await) })
            .put(start)
            .delete(stop),
    );
    if protocol == Protocol::Snmp {
        for action in SnmpAction::worker_actions() {
            router = router.route(
                &protocol.path(&Operation::Snmp(action, Value::Null)),
                post(move |State(s): Listener, Json(input): Json<Value>| {
                    perform(s, Operation::Snmp(action, input))
                })
                .layer(DefaultBodyLimit::max(action.body_limit())),
            );
        }
    } else if protocol == Protocol::Dhcp {
        router = router.route(
            &protocol.path(&Operation::Leases),
            get(|State(s): Listener| perform(s, Operation::Leases)).delete(
                |State(s): Listener, Json(lease): Json<Lease>| {
                    perform(s, Operation::Release(lease))
                },
            ),
        );
    } else {
        router = router.route(
            &protocol.path(&Operation::Requests),
            get(|State(s): Listener| perform(s, Operation::Requests))
                .delete(|State(s): Listener| perform(s, Operation::Clear)),
        );
        if protocol != Protocol::Ntp {
            router = router.route(
                &protocol.path(&Operation::Sessions),
                get(|State(s): Listener| perform(s, Operation::Sessions)),
            );
        }
    }
    super::serve(router.with_state(server.clone()), server.subscribe()).await;
    let _ = server.stop().await;
    Ok(())
}
