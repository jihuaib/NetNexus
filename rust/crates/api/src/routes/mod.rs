mod bmp;
mod routing;
mod syslog;
mod system;

use crate::{
    assets::asset,
    error::{bad, Error},
    middleware::{authorize, check_origin},
    websocket, App,
};
use axum::{
    extract::DefaultBodyLimit,
    middleware::from_fn_with_state,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

type Reply = Result<Json<Value>, Error>;

fn ok(data: impl Serialize) -> Reply {
    Ok(Json(json!({"status":"success","msg":"","data":data})))
}

pub(crate) fn router(app: App) -> Router {
    let api = Router::new()
        .merge(routing::resources())
        .route("/status", get(system::status))
        .route(
            "/preferences",
            get(system::preferences).put(system::save_preferences),
        )
        .route(
            "/syslog/config",
            get(syslog::config).put(syslog::save_config),
        )
        .route(
            "/syslog/runtime",
            get(syslog::runtime).put(syslog::set_runtime),
        )
        .route(
            "/syslog/messages",
            get(syslog::messages).delete(syslog::clear),
        )
        .route("/syslog/messages/{id}", get(syslog::detail))
        .route("/bmp/sample/routes", get(bmp::routes))
        .route_layer(from_fn_with_state(app.clone(), authorize))
        .route("/session", post(system::session))
        .route("/events", get(websocket::upgrade));
    Router::new()
        .nest("/api/v2", api)
        .fallback(get(asset))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(from_fn_with_state(app.clone(), check_origin))
        .with_state(app)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    page: Option<u32>,
    page_size: Option<u32>,
}
impl Page {
    fn limits(&self) -> Result<(u32, u32), Error> {
        let (page, size) = (self.page.unwrap_or(1), self.page_size.unwrap_or(20));
        if page == 0 || !(1..=100).contains(&size) {
            return Err(bad("页码或每页数量无效".into()));
        }
        Ok((page, size))
    }
}
