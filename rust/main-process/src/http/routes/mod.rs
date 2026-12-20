//! Public same-origin HTTP and WebSocket routes. Authenticate before forwarding.
mod bmp_sample;
mod desktop;
mod external;
mod grpc;
mod routing;
mod rpki;
mod services;
mod syslog;
mod system;
mod tools;
mod transfers;
mod updates;
mod yang;

use super::{
    assets::asset,
    middleware::{authorize, check_origin},
    websocket, App,
};
use axum::{
    extract::DefaultBodyLimit,
    middleware::from_fn_with_state,
    routing::{get, post},
    Router,
};
use netnexus_protocol_http::{
    error::{bad, Error},
    ok, revision, Reply,
};
use serde::Deserialize;

const MANAGEMENT_REQUEST_BYTES: usize = 16 * 1024;
const DEFAULT_PAGE_SIZE: u32 = 20;

pub(crate) fn router(app: App) -> Router {
    let api = Router::new()
        .merge(desktop::resources(app.endpoint.desktop))
        .merge(updates::resources(app.endpoint.desktop))
        .merge(external::resources())
        .merge(services::resources())
        .merge(routing::resources(&app))
        .merge(rpki::resources())
        .merge(grpc::resources())
        .merge(yang::resources())
        .merge(transfers::resources())
        .merge(tools::resources())
        .route("/status", get(system::status))
        .route("/processes", get(system::processes))
        .route("/logging", get(system::logging).put(system::save_logging))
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
        .route("/bmp/sample/routes", get(bmp_sample::routes))
        .route_layer(from_fn_with_state(app.clone(), authorize))
        .route("/session", post(system::session))
        .route("/events", get(websocket::upgrade));
    Router::new()
        .nest("/api/v2", api)
        .fallback(get(asset))
        .layer(DefaultBodyLimit::max(MANAGEMENT_REQUEST_BYTES))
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
        let (page, size) = (
            self.page.unwrap_or(1),
            self.page_size.unwrap_or(DEFAULT_PAGE_SIZE),
        );
        if page == 0 || !netnexus_core::PAGE_SIZES.contains(&size) {
            return Err(bad("页码或每页数量无效".into()));
        }
        Ok((page, size))
    }
}
