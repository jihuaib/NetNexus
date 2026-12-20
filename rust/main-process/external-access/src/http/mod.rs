//! Legacy loopback API. No management routes, bootstrap grants, or arbitrary commands.
mod parameters;

use crate::{Settings, HOST};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    body::{Bytes, Incoming},
    header::{HeaderValue, CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, HOST as HOST_HEADER, ORIGIN},
    server::conn::http1,
    service::service_fn,
    Method, Request, Response, StatusCode,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use netnexus_core::{BmpQuery, BmpReader, Error};
use serde_json::{json, Value};
use std::{convert::Infallible, io, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::watch, task::JoinSet, time::timeout};

const ROUTE_DETAIL_BODY_BYTES: usize = 512 * 1024;
const REQUEST_BODY_BYTES: usize = 64 * 1024;
const HTTP_PORT: u16 = 80;
const QUERY_TIMEOUT: Duration = Duration::from_secs(10);
const HEADER_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_CONNECTIONS: usize = 64;

type Reply = Response<Full<Bytes>>;

fn response(code: StatusCode, value: Value) -> Reply {
    let bytes = if value.is_null() {
        Vec::new()
    } else {
        serde_json::to_vec(&value).expect("JSON value")
    };
    Response::builder()
        .status(code)
        .header(CONTENT_TYPE, "application/json; charset=utf-8")
        .header("cache-control", "no-store")
        .header("x-content-type-options", "nosniff")
        .body(Full::new(Bytes::from(bytes)))
        .expect("fixed response headers")
}

fn ok(msg: &str, data: Value) -> Reply {
    // Move a potentially large route page into the envelope without cloning it.
    let mut body = json!({"status":"success","msg":msg});
    body["data"] = data;
    response(StatusCode::OK, body)
}

fn error(status: StatusCode, code: &str, msg: &str) -> Reply {
    response(
        status,
        json!({"status":"error","code":code,"msg":msg,"data":null}),
    )
}

enum Endpoint {
    Service,
    Bmp,
    Query(BmpQuery),
}

impl Endpoint {
    fn lookup(path: &str) -> Option<Self> {
        use BmpQuery::*;
        Some(match path.strip_prefix("/api/v1/")? {
            "status" => Self::Service,
            "bmp/status" => Self::Bmp,
            "bmp/clients" => Self::Query(Clients),
            "bmp/sessions" => Self::Query(Sessions),
            "bmp/instances" => Self::Query(Instances),
            "bmp/routes" => Self::Query(Routes),
            "bmp/routes/detail" => Self::Query(RouteDetail),
            "bmp/instances/routes" => Self::Query(InstanceRoutes),
            "bmp/instances/routes/detail" => Self::Query(InstanceRouteDetail),
            "bmp/statistics/session" => Self::Query(SessionStatistics),
            "bmp/statistics/instance" => Self::Query(InstanceStatistics),
            "bmp/persistence/status" => Self::Query(PersistenceStatus),
            "bmp/persistence/routes" => Self::Query(PersistedRoutes),
            _ => return None,
        })
    }

    fn method(&self) -> Method {
        match self {
            Self::Service
            | Self::Bmp
            | Self::Query(BmpQuery::Clients | BmpQuery::PersistenceStatus) => Method::GET,
            Self::Query(_) => Method::POST,
        }
    }

    fn limit(&self) -> usize {
        match self {
            Self::Query(
                BmpQuery::RouteDetail | BmpQuery::InstanceRouteDetail | BmpQuery::PersistedRoutes,
            ) => ROUTE_DETAIL_BODY_BYTES,
            _ => REQUEST_BODY_BYTES,
        }
    }
}

fn message(query: BmpQuery, data: &Value) -> &'static str {
    use BmpQuery::*;
    match query {
        Clients => "获取客户端列表成功",
        Sessions => "获取对等体列表成功",
        Instances => "获取实例列表成功",
        Routes => "获取路由列表成功",
        RouteDetail => "获取路由详情成功",
        InstanceRoutes => "BGP实例获取路由列表成功",
        InstanceRouteDetail => "BGP实例获取路由详情成功",
        SessionStatistics => "获取BGP统计报表成功",
        InstanceStatistics => "获取BGP实例统计报表成功",
        PersistenceStatus if data["ready"] == false && data["journalMode"].is_null() => {
            "BMP持久化数据库尚未创建"
        }
        PersistenceStatus => "获取BMP持久化状态成功",
        PersistedRoutes => "查询持久化路由成功",
    }
}

fn local(req: &Request<Incoming>, port: u16) -> bool {
    let headers = req.headers();
    let Some(host) = headers.get(HOST_HEADER).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let bound = host == format!("{HOST}:{port}")
        || host.eq_ignore_ascii_case(&format!("localhost:{port}"))
        || (port == HTTP_PORT && (host == HOST || host.eq_ignore_ascii_case("localhost")));
    bound
        && headers
            .get_all(ORIGIN)
            .iter()
            .all(|origin| origin.as_bytes() == format!("http://{host}").as_bytes())
}

async fn read_body(req: Request<Incoming>, limit: usize) -> Result<Value, Reply> {
    // An early rejection can leave unread bytes on the HTTP/1 stream. Tell
    // clients not to return this connection to the pool for the next request.
    let incomplete = |status, code, message| {
        let mut reply = error(status, code, message);
        reply
            .headers_mut()
            .insert(CONNECTION, HeaderValue::from_static("close"));
        reply
    };
    let oversized = || {
        incomplete(
            StatusCode::PAYLOAD_TOO_LARGE,
            "REQUEST_TOO_LARGE",
            "请求体过大",
        )
    };
    if req
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .is_some_and(|n| n > limit as u64)
    {
        return Err(oversized());
    }
    let body = timeout(
        QUERY_TIMEOUT,
        Limited::new(req.into_body(), limit).collect(),
    )
    .await
    .map_err(|_| incomplete(StatusCode::REQUEST_TIMEOUT, "REQUEST_TIMEOUT", "请求超时"))?
    .map_err(|_| oversized())?
    .to_bytes();
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    serde_json::from_slice(&body).map_err(|_| {
        error(
            StatusCode::BAD_REQUEST,
            "INVALID_JSON",
            "请求体必须是合法 JSON",
        )
    })
}

async fn handle(req: Request<Incoming>, settings: Settings, reader: BmpReader) -> Reply {
    if !local(&req, settings.port) {
        return error(StatusCode::FORBIDDEN, "FORBIDDEN", "请求来源或权限不符");
    }
    if req.method() == Method::OPTIONS {
        return response(StatusCode::NO_CONTENT, Value::Null);
    }
    let Some(endpoint) = Endpoint::lookup(req.uri().path()) else {
        return error(StatusCode::NOT_FOUND, "ROUTE_NOT_FOUND", "接口不存在");
    };
    if req.method() != endpoint.method() {
        return response(
            StatusCode::METHOD_NOT_ALLOWED,
            json!({
                "status":"error","code":"METHOD_NOT_ALLOWED","msg":"请求方法不支持",
                "data":{"allowedMethods":[endpoint.method().as_str()]}
            }),
        );
    }
    let query = match endpoint {
        Endpoint::Service => {
            return ok(
                "API服务状态获取成功",
                json!({
                    "running":true, "enabled":true, "host":HOST, "port":settings.port, "modules":["bmp"]
                }),
            )
        }
        Endpoint::Bmp => return ok("获取BMP状态成功", json!({"running":reader.running().await})),
        Endpoint::Query(q) => q,
    };
    let input = if req.method() == Method::POST {
        let body = match read_body(req, endpoint.limit()).await {
            Ok(body) => body,
            Err(reply) => return reply,
        };
        match parameters::normalize(query, &body, settings.max_page_size) {
            Ok(input) => input,
            Err(e) => return error(StatusCode::BAD_REQUEST, "INVALID_PARAMETER", &e.to_string()),
        }
    } else {
        json!({})
    };
    match reader.query(query, input).await {
        Ok(data) => ok(message(query, &data), data),
        Err(Error::Invalid(msg)) if msg == "BMP未启动" => {
            error(StatusCode::CONFLICT, "BMP_NOT_RUNNING", &msg)
        }
        Err(Error::Invalid(msg)) => error(StatusCode::BAD_REQUEST, "BMP_QUERY_FAILED", &msg),
        Err(Error::Stopping) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "SERVICE_STOPPING",
            "正在退出",
        ),
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "服务内部错误",
        ),
    }
}

pub(super) async fn serve(
    listener: Arc<TcpListener>,
    reader: BmpReader,
    settings: watch::Receiver<Settings>,
    mut stop: watch::Receiver<bool>,
) -> io::Result<()> {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => break,
            Some(_) = clients.join_next(), if !clients.is_empty() => (),
            incoming = listener.accept(), if clients.len() < MAX_CONNECTIONS => {
                let (stream, _) = incoming?;
                let reader = reader.clone();
                let settings = settings.clone();
                clients.spawn(async move {
                    let service = service_fn(move |req| {
                        let settings = *settings.borrow();
                        let reader = reader.clone();
                        async move { Ok::<_, Infallible>(handle(req, settings, reader).await) }
                    });
                    // Bound idle headers and slow readers. All connections are owned by
                    // the listener so no old keep-alive can issue queries after a switch.
                    let mut builder = http1::Builder::new();
                    builder.timer(TokioTimer::new()).header_read_timeout(HEADER_TIMEOUT);
                    let _ = timeout(CONNECTION_TIMEOUT,
                        builder.serve_connection(TokioIo::new(stream), service)).await;
                });
            }
        }
    }
    clients.shutdown().await;
    Ok(())
}
