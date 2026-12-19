use super::{ok, Page, Reply};
use crate::main_process::App;
use axum::extract::{Query, State};
use netnexus_protocol_http::error::failure;

pub(super) async fn routes(State(app): State<App>, Query(query): Query<Page>) -> Reply {
    let (page, size) = query.limits()?;
    ok(app.runtime.sample_page(page, size).await.map_err(failure)?)
}
