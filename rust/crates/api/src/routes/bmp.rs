use super::{ok, Page, Reply};
use crate::{error::failure, App};
use axum::extract::{Query, State};

pub(super) async fn routes(State(app): State<App>, Query(query): Query<Page>) -> Reply {
    let (page, size) = query.limits()?;
    ok(app.runtime.sample_page(page, size).await.map_err(failure)?)
}
