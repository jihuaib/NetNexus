//! Public loopback management boundary. Worker-only routes stay off this router.
mod assets;
mod middleware;
mod routes;
mod websocket;

use super::App;
pub(super) use routes::router;
