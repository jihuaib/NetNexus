//! One HTTP resource table and response format for local and supervised routing.
//! This layer does not own an application instance or a child process.
pub mod error;
pub mod routing;

use axum::{
    http::{header, HeaderMap},
    Json,
};
use error::{bad, Error};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::Arc;

// Only the native shell can supply a destination chooser. The browser receives
// the same export as a download and cannot specify a path on the service host.
pub type MrtWriter = Arc<dyn Fn(&str, &str) -> anyhow::Result<Option<String>> + Send + Sync>;

pub type Reply = Result<Json<Value>, Error>;

pub fn ok(data: impl Serialize) -> Reply {
    Ok(Json(json!({"status":"success","msg":"","data":data})))
}

pub fn revision(headers: &HeaderMap) -> Result<u64, Error> {
    headers
        .get(header::IF_MATCH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim_matches('"').parse().ok())
        .ok_or_else(|| bad("缺少有效的 If-Match 配置修订号".into()))
}
