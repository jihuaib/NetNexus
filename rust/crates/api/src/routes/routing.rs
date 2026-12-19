//! Protocol resources shared by Tauri and the standalone web client.
//! The wire API accepts named JSON fields, never a caller-specified command or filesystem path.
use super::{ok, Reply};
use crate::{
    error::{bad, failure, forbidden},
    App,
};
use axum::{
    extract::{DefaultBodyLimit, State},
    http::{header, HeaderMap},
    routing::{get, post, MethodRouter},
    Extension, Json, Router,
};
use netnexus_core::Protocol::{self, Bgp, Bmp};
use netnexus_security::Role;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
struct Transition {
    running: bool,
    revision: u64,
}

fn runtime(protocol: Protocol) -> MethodRouter<App> {
    get(move |State(app): State<App>| async move {
        let method = match protocol {
            Bgp => "getRuntime",
            Bmp => "getRuntimeState",
        };
        ok(app
            .runtime
            .routing
            .request(protocol, method, vec![])
            .await?)
    })
    .put(
        move |State(app): State<App>, Json(req): Json<Transition>| async move {
            ok(app
                .runtime
                .routing
                .set_running(protocol, req.running, req.revision)
                .await?)
        },
    )
}

fn config(protocol: Protocol, name: &'static str) -> MethodRouter<App> {
    get(move |State(app): State<App>| async move {
        ok(app
            .runtime
            .routing
            .config(protocol, name.into(), None)
            .await?)
    })
    .put(
        move |State(app): State<App>, headers: HeaderMap, Json(config): Json<Value>| async move {
            let revision = headers
                .get(header::IF_MATCH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim_matches('"').parse().ok())
                .ok_or_else(|| bad("缺少有效的 If-Match 配置修订号".into()))?;
            ok(app
                .runtime
                .routing
                .config(protocol, name.into(), Some((revision, config)))
                .await?)
        },
    )
}

fn read(protocol: Protocol, method: &'static str) -> MethodRouter<App> {
    get(move |State(app): State<App>| async move {
        ok(app
            .runtime
            .routing
            .request(protocol, method, vec![])
            .await?)
    })
}

fn database(protocol: Protocol, info: &'static str, delete: &'static str) -> MethodRouter<App> {
    read(protocol, info).delete(move |State(app): State<App>| async move {
        ok(app
            .runtime
            .routing
            .request(protocol, delete, vec![])
            .await?)
    })
}

async fn export_mrt(State(app): State<App>, Json(options): Json<Value>) -> Reply {
    if !options.is_object() {
        return Err(bad("导出选项必须为对象".into()));
    }
    let export = app
        .runtime
        .routing
        .request(Bgp, "exportMrt", vec![options])
        .await?;
    let Some(writer) = app.endpoint.mrt_writer.clone() else {
        return ok(export);
    };
    let count = export["routeCount"].clone();
    let path = tokio::task::spawn_blocking(move || {
        let name = export["fileName"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("缺少 MRT 文件名"))?;
        let data = export["base64"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("缺少 MRT 文件数据"))?;
        writer(name, data)
    })
    .await
    .map_err(failure)?
    .map_err(|e| bad(e.to_string()))?;
    match path {
        Some(path) => ok(json!({"routeCount":count, "filePath":path})),
        None => ok(json!({"canceled":true})),
    }
}

fn action(protocol: Protocol, method: &'static str) -> MethodRouter<App> {
    post(
        move |State(app): State<App>, Json(body): Json<Value>| async move {
            if !body.is_object() {
                return Err(bad("请求必须为对象".into()));
            }
            ok(app
                .runtime
                .routing
                .request(protocol, method, vec![body])
                .await?)
        },
    )
}

fn query(
    protocol: Protocol,
    method: &'static str,
    fields: &'static [&'static str],
) -> MethodRouter<App> {
    post(
        move |State(app): State<App>,
              Extension(role): Extension<Role>,
              Json(mut body): Json<Value>| async move {
            let object = body
                .as_object_mut()
                .ok_or_else(|| bad("请求必须为对象".into()))?;
            let mut args: Vec<Value> = fields
                .iter()
                .map(|field| object.remove(*field).unwrap_or_default())
                .collect();
            if let Role::BmpMonitor(key) = role {
                // The grant determines the client, even if a nested descriptor is forged.
                if method == "getClient" {
                    if args[0] != key {
                        return Err(forbidden());
                    }
                } else {
                    let client = app
                        .runtime
                        .routing
                        .request(Bmp, "getClient", vec![Value::String(key.clone())])
                        .await?;
                    if client["clientKey"] != key {
                        return Err(forbidden());
                    }
                    args[0] = client;
                }
            }
            if method == "importRouteViewsData"
                && !(args[0]["base64"].is_string()
                    || args[0].as_str().is_some_and(|s| s.starts_with("builtin:")))
            {
                return Err(bad("请上传 MRT 文件或选择内置样例".into()));
            }
            ok(app.runtime.routing.request(protocol, method, args).await?)
        },
    )
}

pub(super) fn resources() -> Router<App> {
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
        ($($name:literal),*) => {$(
            family!($name);
            bgp=bgp.route(concat!("/config/",$name,"RouteConfig"),config(Bgp,concat!($name,"RouteConfig")));
        )*}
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

    let bmp = Router::new()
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
        );
    Router::new()
        .nest("/bgp", bgp)
        .nest("/bmp", bmp)
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
        .route(
            "/bgp/mrt/import",
            query(
                Bgp,
                "importRouteViewsData",
                &["file", "limit", "addressFamily"],
            )
            .layer(DefaultBodyLimit::max(44 * 1024 * 1024)),
        )
}
