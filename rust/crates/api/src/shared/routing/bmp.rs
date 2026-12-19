//! BMP configuration, collector queries and monitor operations.
use super::{action, config, database, query, read, runtime};
use axum::Router;
use netnexus_core::{BmpQuery, Error, Protocol::Bmp, Routing};
use serde_json::{json, Value};
use std::sync::Arc;

// These are internal to the host/worker pipe, outside the public route table.
pub(crate) const CLIENT_HEADER: &str = "x-netnexus-bmp-client";
pub(crate) const EXTERNAL_QUERY: &str = "/api/v2/bmp/external-query";

pub(crate) async fn read_external(
    routing: &Routing,
    query: BmpQuery,
    input: Value,
) -> Result<Value, Error> {
    routing
        .request(Bmp, "getExternalQuery", vec![json!(query), input])
        .await
}

pub(super) fn resources() -> Router<Arc<Routing>> {
    Router::new()
        .route("/config", config(Bmp, "BmpConfig"))
        .route("/config/TcpAoSettings", config(Bmp, "TcpAoSettings"))
        .route("/config/TcpMd5Settings", config(Bmp, "TcpMd5Settings"))
        .route("/runtime", runtime(Bmp))
        .route("/clients", read(Bmp, "getClientList"))
        .route("/clients/remove", action(Bmp, "deleteClientData"))
        .route(
            "/database",
            database(
                Bmp,
                "getPersistenceDatabaseInfo",
                "deletePersistenceDatabase",
            ),
        )
        .route("/persistence", read(Bmp, "getPersistenceStatus"))
        .route("/routes/query", action(Bmp, "getPersistedRoutes"))
        .route(
            "/lens",
            query(Bmp, "getRouteLens", &["query", "routeState"]),
        )
        .route("/assurance", action(Bmp, "getRouteAssurance"))
        .route(
            "/assurance/state",
            query(Bmp, "setRouteAssuranceEnabled", &["enabled", "filters"]),
        )
        .route("/monitor/client", query(Bmp, "getClient", &["clientKey"]))
        .route(
            "/monitor/sessions",
            query(Bmp, "getBgpSessions", &["client"]),
        )
        .route(
            "/monitor/sessions/routes",
            query(
                Bmp,
                "getBgpRoutes",
                &[
                    "client",
                    "session",
                    "af",
                    "ribType",
                    "page",
                    "pageSize",
                    "routeState",
                    "prefixFilter",
                ],
            ),
        )
        .route(
            "/monitor/sessions/detail",
            query(
                Bmp,
                "getBgpRouteDetail",
                &["client", "session", "af", "ribType", "routeKey"],
            ),
        )
        .route(
            "/monitor/sessions/stale",
            query(
                Bmp,
                "purgeStaleBgpRoutes",
                &["client", "session", "af", "ribType"],
            ),
        )
        .route(
            "/monitor/sessions/statistics",
            query(Bmp, "getBgpStatisticsReports", &["client"]),
        )
        .route(
            "/monitor/instances",
            query(Bmp, "getBgpInstances", &["client"]),
        )
        .route(
            "/monitor/instances/routes",
            query(
                Bmp,
                "getBgpInstanceRoutes",
                &[
                    "client",
                    "instance",
                    "page",
                    "pageSize",
                    "routeState",
                    "prefixFilter",
                ],
            ),
        )
        .route(
            "/monitor/instances/detail",
            query(
                Bmp,
                "getBgpInstanceRouteDetail",
                &["client", "instance", "routeKey"],
            ),
        )
        .route(
            "/monitor/instances/stale",
            query(Bmp, "purgeStaleBgpInstanceRoutes", &["client", "instance"]),
        )
        .route(
            "/monitor/instances/statistics",
            query(Bmp, "getBgpInstanceStatisticsReports", &["client"]),
        )
}
