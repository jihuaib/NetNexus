//! BGP configuration, peers, route operations and MRT import/export.
use super::{action, config, database, query, read, runtime};
use crate::{
    error::{bad, failure, forbidden, Error},
    ok, MrtWriter, Reply,
};
use axum::{
    body::{Body, HttpBody},
    extract::{DefaultBodyLimit, Query, State},
    http::{header, HeaderMap, StatusCode},
    routing::post,
    Extension, Json, Router,
};
use futures_util::StreamExt;
use netnexus_routing::{Protocol::Bgp, Routing};
use netnexus_security::Role;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncSeekExt, AsyncWriteExt, BufWriter},
    sync::Semaphore,
    time::timeout,
};

const MRT_IMPORT_REQUEST_BYTES: usize = 44 * 1024 * 1024;
const MAX_MRT_UPLOADS: usize = 1;
const MAX_MRT_UPLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MRT_WRITE_BUFFER_BYTES: usize = 256 * 1024;
const MRT_UPLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const MRT_UPLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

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
        .route(
            "/mrt/stream",
            post(stream_mrt).layer(Extension(Arc::new(Semaphore::new(MAX_MRT_UPLOADS)))),
        )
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
        .layer(DefaultBodyLimit::max(MRT_IMPORT_REQUEST_BYTES)),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImportOptions {
    address_family: u8,
    limit: Option<u32>,
}

async fn stream_mrt(
    State(routing): State<Arc<Routing>>,
    Extension(role): Extension<Role>,
    Extension(slots): Extension<Arc<Semaphore>>,
    Query(options): Query<ImportOptions>,
    headers: HeaderMap,
    body: Body,
) -> Reply {
    if role != Role::Operator {
        return Err(forbidden());
    }
    if !headers
        .get(header::CONTENT_TYPE)
        .is_some_and(|value| value == "application/octet-stream")
    {
        return Err(Error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "请上传 MRT 二进制文件".into(),
        ));
    }
    let permit = slots.try_acquire_owned().map_err(|_| {
        Error(
            StatusCode::CONFLICT,
            "已有 MRT 文件正在导入，请稍后再试".into(),
        )
    })?;
    let job = routing
        .prepare_mrt(options.address_family, options.limit)
        .await?;
    let file = timeout(MRT_UPLOAD_TIMEOUT, stage_mrt(body))
        .await
        .map_err(upload_timeout)??;
    // Keep the upload slot through the transaction even if the client leaves.
    tokio::spawn(async move {
        let _permit = permit;
        ok(routing.import_mrt(job, file).await?)
    })
    .await
    .map_err(failure)?
}

fn upload_timeout(_: tokio::time::error::Elapsed) -> Error {
    Error(StatusCode::REQUEST_TIMEOUT, "MRT 文件上传超时".into())
}

// The worker owns the anonymous file. No path crosses the HTTP or process
// boundary, and dropping this future also releases an interrupted upload.
async fn stage_mrt(body: Body) -> Result<std::fs::File, Error> {
    let too_large = || Error(StatusCode::PAYLOAD_TOO_LARGE, "MRT 文件超过 2 GiB".into());
    if body.size_hint().lower() > MAX_MRT_UPLOAD_BYTES {
        return Err(too_large());
    }
    let file = tokio::task::spawn_blocking(tempfile::tempfile)
        .await
        .map_err(failure)?
        .map_err(failure)?;
    let mut output =
        BufWriter::with_capacity(MRT_WRITE_BUFFER_BYTES, tokio::fs::File::from_std(file));
    let mut chunks = body.into_data_stream();
    let mut remaining = MAX_MRT_UPLOAD_BYTES;
    while let Some(chunk) = timeout(MRT_UPLOAD_IDLE_TIMEOUT, chunks.next())
        .await
        .map_err(upload_timeout)?
    {
        let chunk = chunk.map_err(|_| bad("MRT 文件上传中断".into()))?;
        remaining = remaining
            .checked_sub(chunk.len() as u64)
            .ok_or_else(too_large)?;
        output.write_all(&chunk).await.map_err(failure)?;
    }
    output.flush().await.map_err(failure)?;
    let mut file = output.into_inner();
    file.rewind().await.map_err(failure)?;
    Ok(file.into_std().await)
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
pub async fn write_export(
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
