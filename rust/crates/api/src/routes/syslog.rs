use super::{ok, Page, Reply};
use crate::{
    error::{bad, Error},
    App,
};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    Json,
};
use netnexus_core::SyslogConfig;
use serde::Deserialize;

pub(super) async fn config(State(app): State<App>) -> Reply {
    ok(app.runtime.syslog_config().await)
}

pub(super) async fn save_config(
    State(app): State<App>,
    headers: HeaderMap,
    Json(config): Json<SyslogConfig>,
) -> Reply {
    let revision = headers
        .get(header::IF_MATCH)
        .and_then(|h| h.to_str().ok())
        .and_then(|value| value.trim_matches('"').parse::<u64>().ok())
        .ok_or_else(|| bad("缺少有效的 If-Match 配置修订号".into()))?;
    ok(app.runtime.set_syslog_config(revision, config).await?)
}

pub(super) async fn runtime(State(app): State<App>) -> Reply {
    ok(app.runtime.syslog_runtime().await)
}

#[derive(Deserialize)]
pub(super) struct StateChange {
    running: bool,
    revision: u64,
}

pub(super) async fn set_runtime(State(app): State<App>, Json(change): Json<StateChange>) -> Reply {
    ok(app
        .runtime
        .set_running(change.revision, change.running)
        .await?)
}

pub(super) async fn messages(State(app): State<App>, Query(query): Query<Page>) -> Reply {
    let (page, size) = query.limits()?;
    ok(app.runtime.messages(page, size).await)
}

pub(super) async fn detail(State(app): State<App>, Path(id): Path<u64>) -> Reply {
    ok(app
        .runtime
        .message(id)
        .await
        .ok_or_else(|| Error(StatusCode::NOT_FOUND, "消息不存在或已过期".into()))?)
}

pub(super) async fn clear(State(app): State<App>) -> Reply {
    ok(app.runtime.clear_messages().await)
}
