//! BGP configuration, peers, route operations and MRT import/export.
use super::{action, config, database, query, read, runtime};
use crate::shared::{
    error::{bad, failure},
    ok, MrtWriter, Reply,
};
use axum::{
    extract::{DefaultBodyLimit, State},
    routing::post,
    Extension, Json, Router,
};
use netnexus_core::{Protocol::Bgp, Routing};
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) fn resources() -> Router<Arc<Routing>> {
    let mut bgp = Router::new()
        .route("/config", config(Bgp, "BgpConfig"))
        .route("/runtime", runtime(Bgp))
        .route("/instances", read(Bgp, "getInstanceInfo"))
        .route("/peers", read(Bgp, "getPeerInfo"))
        .route("/peers/ipv4", action(Bgp, "configIpv4Peer"))
        .route("/peers/ipv6", action(Bgp, "configIpv6Peer"))
        .route("/peers/remove", action(Bgp, "deletePeer"))
        .route("/peers/packet", action(Bgp, "sendRawPacket"))
        .route(
            "/database",
            database(Bgp, "getRouteDatabaseInfo", "deleteRouteDatabase"),
        )
        .route("/groups", read(Bgp, "getRouteGroupStates"))
        .route("/groups/withdraw", action(Bgp, "withdrawRouteGroup"))
        .route(
            "/routes/query",
            query(
                Bgp,
                "getRoutes",
                &["addressFamily", "page", "pageSize", "options"],
            ),
        )
        .route(
            "/routes/detail",
            query(Bgp, "getRouteDetail", &["addressFamily", "route"]),
        )
        .route(
            "/routes/clear",
            query(
                Bgp,
                "deleteAllRoutesByFamily",
                &["addressFamily", "options"],
            ),
        )
        .route("/mrt/samples", read(Bgp, "getDefaultMrtFiles"))
        .route("/mrt/export", post(export_mrt));

    for key in [
        "Ipv4PeerConfig",
        "Ipv6PeerConfig",
        "Ipv4UNCRouteConfig",
        "Ipv6UNCRouteConfig",
        "Ipv4LabelRouteConfig",
    ] {
        bgp = bgp.route(&format!("/config/{key}"), config(Bgp, key));
    }
    macro_rules! family {
        ($name:literal) => {{
            bgp = bgp
                .route(
                    concat!("/routes/", $name, "/announce"),
                    action(Bgp, concat!("generate", $name, "Routes")),
                )
                .route(
                    concat!("/routes/", $name, "/withdraw"),
                    action(Bgp, concat!("delete", $name, "Routes")),
                );
        }};
    }
    family!("Ipv4");
    family!("Ipv6");
    macro_rules! families {
        ($($name:literal),*) => {
            $(
                family!($name);
                bgp = bgp.route(
                    concat!("/config/", $name, "RouteConfig"),
                    config(Bgp, concat!($name, "RouteConfig")),
                );
            )*
        };
    }
    families!(
        "Vpnv4",
        "Vpnv6",
        "Evpn",
        "LinkState",
        "LinkStateVpn",
        "Ipv4Multicast",
        "Ipv6Multicast",
        "Ipv4Unreachability",
        "Ipv6Unreachability",
        "Ipv4Mdt",
        "Ipv4SrPolicy",
        "Ipv6SrPolicy",
        "Ipv4Qp",
        "Ipv6Qp",
        "Ipv4Mvpn",
        "Ipv6Mvpn"
    );

    bgp.route(
        "/mrt/import",
        query(
            Bgp,
            "importRouteViewsData",
            &["file", "limit", "addressFamily"],
        )
        .layer(DefaultBodyLimit::max(44 * 1024 * 1024)),
    )
}

async fn export_mrt(
    State(routing): State<Arc<Routing>>,
    writer: Option<Extension<MrtWriter>>,
    Json(options): Json<Value>,
) -> Reply {
    if !options.is_object() {
        return Err(bad("导出选项必须为对象".into()));
    }
    let export = routing.request(Bgp, "exportMrt", vec![options]).await?;
    match writer {
        Some(Extension(writer)) => write_export(writer, move || Ok(export)).await,
        None => ok(export),
    }
}

// The BGP process produces only the export bytes. File dialogs and file writes
// stay with the native host, after the route snapshot has released its locks.
pub(crate) async fn write_export(
    writer: MrtWriter,
    load: impl FnOnce() -> anyhow::Result<Value> + Send + 'static,
) -> Reply {
    let (count, path) = tokio::task::spawn_blocking(move || {
        let export = load()?;
        let name = export["fileName"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("缺少 MRT 文件名"))?;
        let data = export["base64"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("缺少 MRT 文件数据"))?;
        Ok::<_, anyhow::Error>((export["routeCount"].clone(), writer(name, data)?))
    })
    .await
    .map_err(failure)?
    .map_err(|e| bad(e.to_string()))?;
    match path {
        Some(path) => ok(json!({"routeCount":count, "filePath":path})),
        None => ok(json!({"canceled":true})),
    }
}
