//! Client side of a single inherited HTTP/2 connection. The caller owns the
//! connection future and can close the pipe independently of active requests.
use anyhow::{anyhow, ensure, Context, Result};
use axum::{
    body::{to_bytes, Body},
    extract::Request,
    http::{header, Method, Version},
    response::Response,
};
use futures_util::TryStreamExt;
use hyper::client::conn::http2::{handshake, SendRequest};
use hyper_util::rt::{TokioExecutor, TokioIo};
use netnexus_contracts::process::EVENTS;
use serde_json::Value;
use std::future::Future;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite};
use tokio_util::io::StreamReader;

const JSON_LIMIT: usize = 32 * 1024 * 1024;
const EVENT_LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Clone)]
pub struct Client(SendRequest<Body>);

impl Client {
    pub async fn connect(
        pipes: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    ) -> Result<(Self, impl Future<Output = hyper::Result<()>>)> {
        let (client, connection) = handshake(TokioExecutor::new(), TokioIo::new(pipes)).await?;
        Ok((Self(client), connection))
    }

    pub fn is_closed(&self) -> bool {
        self.0.is_closed()
    }

    pub async fn send(mut self, mut request: Request) -> Result<Response> {
        let path = request.uri().path_and_query().context("缺少资源路径")?;
        ensure!(path.as_str().starts_with("/api/v2/"), "无效资源路径");
        *request.uri_mut() = format!("http://localhost{path}").parse()?;
        *request.version_mut() = Version::HTTP_2;
        self.0.ready().await?;
        Ok(self.0.send_request(request).await?.map(Body::new))
    }

    pub async fn json(self, method: Method, path: &str, input: Value) -> Result<Value> {
        self.json_with_limit(method, path, input, JSON_LIMIT).await
    }

    pub async fn json_with_limit(
        self,
        method: Method,
        path: &str,
        input: Value,
        limit: usize,
    ) -> Result<Value> {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(if input.is_null() {
                Body::empty()
            } else {
                Body::from(serde_json::to_vec(&input)?)
            })?;
        let response = self.send(request).await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), limit).await?;
        let value: Value = serde_json::from_slice(&bytes)?;
        if !status.is_success() {
            return Err(anyhow!(
                "{}",
                value["msg"].as_str().unwrap_or("子进程请求失败")
            ));
        }
        Ok(value)
    }

    pub async fn subscribe(self) -> Result<Events<impl AsyncBufRead + Unpin>> {
        let request = Request::builder().uri(EVENTS).body(Body::empty())?;
        let response = self.send(request).await?;
        ensure!(response.status().is_success(), "订阅协议事件失败");
        let stream = response
            .into_body()
            .into_data_stream()
            .map_err(std::io::Error::other);
        Ok(Events {
            reader: StreamReader::new(stream),
            line: Vec::new(),
        })
    }
}

pub struct Events<R> {
    reader: R,
    line: Vec<u8>,
}

impl<R: AsyncBufRead + Unpin> Events<R> {
    pub async fn receive(&mut self) -> Result<Value> {
        self.receive_bounded(EVENT_LIMIT).await
    }

    // A NETCONF notification can contain up to 2 MiB of XML before JSON escaping.
    pub async fn receive_large_xml(&mut self) -> Result<Value> {
        const XML_EVENT_BYTES: u64 = 16 * 1024 * 1024;
        self.receive_bounded(XML_EVENT_BYTES).await
    }

    async fn receive_bounded(&mut self, limit: u64) -> Result<Value> {
        self.line.clear();
        let size = (&mut self.reader)
            .take(limit)
            .read_until(b'\n', &mut self.line)
            .await?;
        ensure!(
            size != 0 && self.line.last() == Some(&b'\n'),
            "子进程事件流中断"
        );
        Ok(serde_json::from_slice(&self.line)?)
    }
}
