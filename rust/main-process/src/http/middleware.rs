use super::App;
use axum::{
    extract::{MatchedPath, Request, State},
    http::{header, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use netnexus_protocol_http::error::{forbidden, unauthorized, Error};
use netnexus_security::Role;

pub(super) async fn check_origin(State(app): State<App>, req: Request, next: Next) -> Response {
    let h = req.headers();
    if h.get(header::HOST).and_then(|h| h.to_str().ok())
        != app.endpoint.origin.strip_prefix("http://")
        || h.get(header::ORIGIN)
            .is_some_and(|h| h.as_bytes() != app.endpoint.origin.as_bytes())
    {
        return forbidden().into_response();
    }
    let mut res = next.run(req).await;
    if res.status().is_client_error()
        && !res
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v == "application/json")
    {
        res = Error(res.status(), "请求参数或路径无效".into()).into_response();
    }
    let response_headers = res.headers_mut();
    response_headers.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    response_headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    response_headers.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    let socket = app.endpoint.origin.replacen("http://", "ws://", 1);
    let csp = format!("default-src 'self'; connect-src 'self' {socket}; img-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'");
    response_headers.insert(header::CONTENT_SECURITY_POLICY, csp.parse().unwrap());
    res
}

#[derive(Clone)]
pub(super) struct SocketOwner(pub u128);

pub(super) async fn authorize(
    State(app): State<App>,
    mut req: Request,
    next: Next,
) -> Result<Response, Error> {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or_else(unauthorized)?;
    let (role, id) = app
        .endpoint
        .access
        .lock()
        .unwrap()
        .authorize_session(token)
        .ok_or_else(unauthorized)?;
    let path = req.uri().path();
    let allowed = match &role {
        Role::Operator => true,
        Role::ProcessMonitor => {
            req.method() == Method::GET && matches!(path, "/status" | "/preferences" | "/processes")
        }
        // The Syslog monitor can clear its history, but cannot reconfigure or start services.
        Role::Monitor => match *req.method() {
            Method::GET => {
                matches!(
                    path,
                    "/status" | "/preferences" | "/syslog/runtime" | "/syslog/messages"
                ) || path.starts_with("/syslog/messages/")
            }
            Method::DELETE => path == "/syslog/messages",
            _ => false,
        },
        Role::YangNotifications => match *req.method() {
            Method::GET => matches!(
                path,
                "/status" | "/preferences" | "/netconf/notifications/summary"
            ),
            Method::POST => path.starts_with("/netconf/notifications/"),
            _ => false,
        },
        Role::YangEdit(_) => match *req.method() {
            Method::GET => matches!(
                path,
                "/status" | "/preferences" | "/netconf/profiles" | "/yang/runtime"
            ),
            Method::POST => matches!(
                path,
                "/netconf/session"
                    | "/netconf/operations"
                    | "/netconf/operations/cancel"
                    | "/netconf/rpc"
                    | "/netconf/replies/download"
                    | "/yang/workspace"
                    | "/yang/rpc/validate"
                    | "/yang/schema/node"
                    | "/yang/schema/children"
            ),
            _ => false,
        },
        Role::GrpcMonitor => match *req.method() {
            Method::GET => matches!(path, "/status" | "/preferences" | "/grpc/runtime"),
            Method::POST => matches!(
                path,
                "/grpc/messages/list" | "/grpc/messages/detail" | "/grpc/messages/clear"
            ),
            _ => false,
        },
        Role::SnmpMonitor => match *req.method() {
            Method::GET => matches!(path, "/status" | "/preferences" | "/snmp/runtime"),
            Method::POST => matches!(path, "/snmp/traps/search" | "/snmp/traps/detail"),
            Method::DELETE => path == "/snmp/traps",
            _ => false,
        },
        Role::BmpMonitor(_) => match *req.method() {
            Method::GET => matches!(path, "/status" | "/preferences"),
            Method::POST => path.starts_with("/bmp/monitor/"),
            _ => false,
        },
    };
    if !allowed {
        return Err(forbidden());
    }
    if role == Role::Operator {
        req.extensions_mut().insert(SocketOwner(id.as_u128()));
    }
    req.extensions_mut().insert(id);
    req.extensions_mut().insert(role);
    // Record only the registered template. Raw URLs, tokens, request bodies
    // and responses may contain credentials or user-supplied packet data.
    if !tracing::event_enabled!(tracing::Level::ERROR) {
        return Ok(next.run(req).await);
    }
    let method = req.method().clone();
    let route = req.extensions().get::<MatchedPath>().cloned();
    let start = std::time::Instant::now();
    let response = next.run(req).await;
    let route = route.as_ref().map_or("?", MatchedPath::as_str);
    let elapsed_ms = start.elapsed().as_millis() as u64;
    let status = response.status().as_u16();
    match response.status() {
        code if code >= StatusCode::INTERNAL_SERVER_ERROR => {
            tracing::error!(%method, route, status, elapsed_ms, "管理操作失败")
        }
        code if code >= StatusCode::BAD_REQUEST => {
            tracing::warn!(%method, route, status, elapsed_ms, "管理请求被拒绝")
        }
        _ if matches!(method, Method::PUT | Method::DELETE) => {
            tracing::info!(%method, route, status, elapsed_ms, "管理操作完成");
        }
        _ => tracing::debug!(%method, route, status, elapsed_ms, "管理请求完成"),
    }
    Ok(response)
}
