use crate::{access::Role, events, App};
use axum::{
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{header, HeaderMap, Method, StatusCode, Uri},
    middleware::{from_fn_with_state, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use netnexus_syslog::Config;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

#[cfg(has_web_assets)]
#[derive(rust_embed::RustEmbed)]
#[folder = "../../../dist-rust/"]
struct Ui;

type Shared = Arc<App>;
type Reply = Result<Json<Value>, Error>;

pub(crate) struct Error(pub StatusCode, pub String);
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(json!({"status":"error","msg":self.1,"data":null})),
        )
            .into_response()
    }
}

fn ok(data: impl Serialize) -> Reply {
    Ok(Json(json!({"status":"success","msg":"","data":data})))
}

fn unauthorized() -> Error {
    Error(StatusCode::UNAUTHORIZED, "会话或服务访问码无效".into())
}
fn forbidden() -> Error {
    Error(StatusCode::FORBIDDEN, "请求来源或权限不符".into())
}
fn conflict() -> Error {
    Error(StatusCode::CONFLICT, "配置已变更，请刷新后重试".into())
}
fn bad(msg: String) -> Error {
    Error(StatusCode::BAD_REQUEST, msg)
}
fn failure<E: std::fmt::Display>(error: E) -> Error {
    eprintln!("本地服务操作失败: {error}");
    Error(StatusCode::INTERNAL_SERVER_ERROR, "本地服务操作失败".into())
}

pub fn router(app: Shared) -> Router {
    let api = Router::new()
        .route("/status", get(status))
        .route("/preferences", get(preferences).put(save_preferences))
        .route("/syslog/config", get(config).put(save_config))
        .route("/syslog/runtime", get(runtime).put(set_runtime))
        .route("/syslog/messages", get(messages).delete(clear))
        .route("/syslog/messages/{id}", get(detail))
        .route("/bmp/sample/routes", get(routes))
        .route_layer(from_fn_with_state(app.clone(), authorize))
        .route("/session", post(session))
        .route("/events", get(events::upgrade));
    Router::new()
        .nest("/api/v2", api)
        .fallback(get(asset))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(from_fn_with_state(app.clone(), check_origin))
        .with_state(app)
}

async fn check_origin(State(app): State<Shared>, req: Request, next: Next) -> Response {
    let h = req.headers();
    if h.get(header::HOST).and_then(|h| h.to_str().ok()) != app.origin.strip_prefix("http://")
        || h.get(header::ORIGIN)
            .is_some_and(|h| h.as_bytes() != app.origin.as_bytes())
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
    let socket = app.origin.replacen("http://", "ws://", 1);
    let csp = format!("default-src 'self'; connect-src 'self' {socket}; img-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'");
    response_headers.insert(header::CONTENT_SECURITY_POLICY, csp.parse().unwrap());
    res
}

async fn authorize(State(app): State<Shared>, req: Request, next: Next) -> Result<Response, Error> {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or_else(unauthorized)?;
    let role = app
        .access
        .lock()
        .unwrap()
        .authorize(token)
        .ok_or_else(unauthorized)?;
    // The dedicated Syslog monitor can clear its history, but cannot reconfigure or start services.
    if role == Role::Monitor {
        let path = req.uri().path();
        let allowed = match *req.method() {
            Method::GET => {
                matches!(
                    path,
                    "/status" | "/preferences" | "/syslog/runtime" | "/syslog/messages"
                ) || path.starts_with("/syslog/messages/")
            }
            Method::DELETE => path == "/syslog/messages",
            _ => false,
        };
        if !allowed {
            return Err(forbidden());
        }
    }
    Ok(next.run(req).await)
}

async fn asset(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    #[cfg(has_web_assets)]
    if let Some(file) = Ui::get(path) {
        let ty = mime_guess::from_path(path)
            .first_or_octet_stream()
            .to_string();
        return (
            [(header::CONTENT_TYPE, ty)],
            axum::body::Body::from(file.data.into_owned()),
        )
            .into_response();
    }
    #[cfg(not(has_web_assets))]
    let _ = path;
    StatusCode::NOT_FOUND.into_response()
}

#[derive(Deserialize)]
struct Login {
    code: String,
}
async fn session(State(app): State<Shared>, Json(request): Json<Login>) -> Reply {
    let token = app
        .access
        .lock()
        .unwrap()
        .exchange(&request.code)
        .ok_or_else(unauthorized)?;
    ok(json!({"token":token}))
}

async fn status(State(app): State<Shared>) -> Reply {
    ok(
        json!({"version":env!("CARGO_PKG_VERSION"),"instanceId":app.instance.to_string(),
        "mode":if app.desktop {"desktop"} else {"server"},"modules":["syslog","bmp-sample"]}),
    )
}

async fn preferences(State(app): State<Shared>) -> Reply {
    ok(json!({"theme":app.settings.lock().await.theme}))
}

#[derive(Deserialize)]
struct Prefs {
    theme: String,
}
async fn save_preferences(State(app): State<Shared>, Json(update): Json<Prefs>) -> Reply {
    if update.theme.len() > 64 || update.theme.chars().any(char::is_control) {
        return Err(bad("主题名称无效".into()));
    }
    let mut saved = app.settings.lock().await;
    let mut next = saved.clone();
    next.theme = update.theme;
    app.store.save(&next).map_err(failure)?;
    *saved = next;
    ok(json!({"theme":saved.theme}))
}

async fn config(State(app): State<Shared>) -> Reply {
    let saved = app.settings.lock().await;
    ok(json!({"config":saved.config,"revision":saved.revision}))
}

async fn save_config(
    State(app): State<Shared>,
    headers: HeaderMap,
    Json(config): Json<Config>,
) -> Reply {
    let revision = headers
        .get(header::IF_MATCH)
        .and_then(|h| h.to_str().ok())
        .and_then(|value| value.trim_matches('"').parse::<u64>().ok())
        .ok_or_else(|| bad("缺少有效的 If-Match 配置修订号".into()))?;
    update_config(&app, revision, config).await
}

pub(crate) async fn update_config(app: &App, revision: u64, config: Config) -> Reply {
    config.validate().map_err(bad)?;
    let mut saved = app.settings.lock().await;
    if saved.revision != revision {
        return Err(conflict());
    }
    if app.syslog.snapshot().await["running"] == true {
        return Err(Error(
            StatusCode::CONFLICT,
            "请先停止 Syslog 再修改配置".into(),
        ));
    }
    let mut next = saved.clone();
    next.config = config;
    next.revision = revision.checked_add(1).ok_or_else(conflict)?;
    app.store.save(&next).map_err(failure)?;
    *saved = next;
    ok(json!({"config":saved.config,"revision":saved.revision}))
}

async fn runtime(State(app): State<Shared>) -> Reply {
    let saved = app.settings.lock().await;
    ok(app.snapshot(saved.revision).await)
}

#[derive(Deserialize)]
struct StateChange {
    running: bool,
    revision: u64,
}
async fn set_runtime(State(app): State<Shared>, Json(change): Json<StateChange>) -> Reply {
    // Complete the transition even if the initiator closes its window while waiting for bind.
    tokio::spawn(async move {
        let saved = app.settings.lock().await;
        if *app.stopping.borrow() {
            return Err(Error(StatusCode::SERVICE_UNAVAILABLE, "正在退出".into()));
        }
        if saved.revision != change.revision {
            return Err(conflict());
        }
        if app.syslog.snapshot().await["running"] != change.running {
            if change.running {
                app.syslog.start(saved.config.clone()).await
            } else {
                app.syslog.stop().await
            }
            .map_err(bad)?;
        }
        ok(app.snapshot(saved.revision).await)
    })
    .await
    .map_err(failure)?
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
async fn messages(State(app): State<Shared>, Query(query): Query<Page>) -> Reply {
    let (page, size) = query.limits()?;
    ok(app.syslog.list(json!({"page":page,"pageSize":size})).await)
}
async fn detail(State(app): State<Shared>, Path(id): Path<u64>) -> Reply {
    ok(app
        .syslog
        .detail(id)
        .await
        .ok_or_else(|| Error(StatusCode::NOT_FOUND, "消息不存在或已过期".into()))?)
}
async fn clear(State(app): State<Shared>) -> Reply {
    ok(app.syslog.clear().await)
}
async fn routes(State(app): State<Shared>, Query(query): Query<Page>) -> Reply {
    let (page, size) = query.limits()?;
    let data = tokio::task::spawn_blocking(move || app.sample.lock().unwrap().page(page, size))
        .await
        .map_err(failure)?
        .map_err(failure)?;
    ok(data)
}
