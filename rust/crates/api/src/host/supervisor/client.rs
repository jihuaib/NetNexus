//! Requests over the inherited HTTP/2 connection. No public authorization headers.
use super::Worker;
use crate::shared::Kind;
use anyhow::{anyhow, ensure, Context, Result};
use axum::{
    body::{to_bytes, Body},
    extract::Request,
    http::{header, Method, Version},
    response::Response,
};
use hyper::client::conn::http2::SendRequest;
use serde_json::Value;

const JSON_LIMIT: usize = 32 * 1024 * 1024;

impl Worker {
    pub(in crate::host) async fn request(&self, req: Request) -> Result<Response> {
        send(self.client(false).await?, req).await
    }

    pub(super) async fn json(&self, method: Method, path: &str, input: Value) -> Result<Value> {
        // Routing requests, including external POST queries, are never an
        // implicit start. Only the lifecycle owner can launch these workers.
        let launch = !matches!(self.kind, Kind::Bgp | Kind::Bmp)
            && matches!(method, Method::PUT | Method::POST);
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(if input.is_null() {
                Body::empty()
            } else {
                Body::from(serde_json::to_vec(&input)?)
            })?;
        let response = send(self.client(launch).await?, request).await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), JSON_LIMIT).await?;
        let value: Value = serde_json::from_slice(&bytes)?;
        if !status.is_success() {
            return Err(anyhow!(
                "{}",
                value["msg"].as_str().unwrap_or("子进程请求失败")
            ));
        }
        Ok(value)
    }
}

pub(super) async fn send(mut client: SendRequest<Body>, mut request: Request) -> Result<Response> {
    let path = request.uri().path_and_query().context("缺少资源路径")?;
    ensure!(path.as_str().starts_with("/api/v2/"), "无效资源路径");
    *request.uri_mut() = format!("http://localhost{path}").parse()?;
    *request.version_mut() = Version::HTTP_2;
    client.ready().await?;
    Ok(client.send_request(request).await?.map(Body::new))
}
