//! Operator-only same-origin RPKI resources. Imports accept a file body, never
//! a user-specified filesystem path on the desktop or server.
use super::{bad, ok, revision, Reply};
use crate::App;
use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Query, State},
    http::HeaderMap,
    routing::{delete, get, post},
    Json, Router,
};
use futures_util::StreamExt;
use netnexus_core::{RpkiOperation as Op, RPKI_RECORD_BYTES};
use netnexus_protocol_http::{error::failure, routing::Transition};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncWriteExt, BufWriter};

const UPLOAD_BUFFER: usize = 256 * 1024;

async fn config(State(app): State<App>) -> Reply {
    ok(app.runtime.rpki_config(None).await?)
}

async fn save_config(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Value>,
) -> Reply {
    let expected = revision(&headers)?;
    ok(app.runtime.rpki_config(Some((expected, input))).await?)
}

async fn runtime(State(app): State<App>) -> Reply {
    ok(app.runtime.rpki_runtime().await)
}

async fn set_running(State(app): State<App>, Json(change): Json<Transition>) -> Reply {
    ok(app
        .runtime
        .set_rpki_running(change.running, change.revision)
        .await?)
}

pub(super) fn resources() -> Router<App> {
    let mut router = Router::new()
        .route("/rpki/config", get(config).put(save_config))
        .route("/rpki/runtime", get(runtime).put(set_running))
        .route(
            "/rpki/clients",
            get(|State(app): State<App>| perform(app, Op::Clients, json!({}))),
        );
    for (list, add, remove) in [
        (Op::Roas, Op::AddRoa, Op::DeleteRoa),
        (Op::Aspas, Op::AddAspa, Op::DeleteAspa),
        (Op::RouterKeys, Op::AddRouterKey, Op::DeleteRouterKey),
    ] {
        let base = format!("/rpki/{}", list.topic());
        let mut records =
            post(move |State(app): State<App>, Json(input): Json<Value>| perform(app, add, input))
                .delete(move |State(app): State<App>, Json(input): Json<Value>| {
                    perform(app, remove, input)
                });
        if list == Op::RouterKeys {
            records = records.get(move |State(app): State<App>| perform(app, list, json!({})));
        } else {
            let (clear, import) = if list == Op::Roas {
                (Op::DeleteAllRoa, Op::ImportRoa)
            } else {
                (Op::DeleteAllAspa, Op::ImportAspa)
            };
            router = router
                .route(
                    &format!("{base}/query"),
                    post(move |State(app): State<App>, Json(options): Json<Value>| {
                        perform(app, list, options)
                    }),
                )
                .route(
                    &format!("{base}/all"),
                    delete(move |State(app): State<App>| perform(app, clear, json!({}))),
                )
                .route(
                    &format!("{base}/import"),
                    post(
                        move |State(app): State<App>,
                              Query(options): Query<Import>,
                              headers,
                              body| {
                            upload(app, import, options, headers, body)
                        },
                    ),
                );
        }
        router = router.route(
            &base,
            records.layer(DefaultBodyLimit::max(RPKI_RECORD_BYTES)),
        );
    }
    router
}

async fn perform(app: App, op: Op, input: Value) -> Reply {
    let generation = app.runtime.rpki_generation();
    ok(app.runtime.rpki_operation(op, input, generation).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    limit: Option<u64>,
}

async fn upload(app: App, op: Op, options: Import, headers: HeaderMap, body: Body) -> Reply {
    let generation = app.runtime.rpki_generation();
    if !app.runtime.rpki_running().await {
        return Err(bad("请先启动 RPKI 服务".into()));
    }
    let name = headers
        .get("x-file-name")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("import.json");
    let decoded = percent_encoding::percent_decode_str(name).decode_utf8_lossy();
    let name = decoded.rsplit(['/', '\\']).next().unwrap_or("import.json");
    let (file, path) = tempfile::NamedTempFile::new()
        .map_err(failure)?
        .into_parts();
    let mut output = BufWriter::with_capacity(UPLOAD_BUFFER, tokio::fs::File::from_std(file));
    let mut chunks = body.into_data_stream();
    let mut stop = app.runtime.stopping();
    loop {
        let chunk = tokio::select! {
            _ = stop.changed() => return Err(netnexus_core::Error::Stopping.into()),
            chunk = chunks.next() => chunk,
        };
        let Some(chunk) = chunk else { break };
        output
            .write_all(&chunk.map_err(|_| bad("JSON 上传中断".into()))?)
            .await
            .map_err(failure)?;
    }
    output.flush().await.map_err(failure)?;
    drop(output);
    let path_str = path
        .to_str()
        .ok_or_else(|| bad("临时目录路径无效".into()))?;
    let input = json!({"filePath":path_str, "fileName":name, "limit":options.limit});
    // Hold the owner-only temporary file through completion, even if the UI
    // closes after uploading the last byte. TempPath also cleans up on error.
    tokio::spawn(async move {
        let _file = path;
        ok(app.runtime.rpki_operation(op, input, generation).await?)
    })
    .await
    .map_err(failure)?
}
