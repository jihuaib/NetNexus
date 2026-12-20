//! HTTP tester. Only explicitly supplied request fields cross into the outbound client.
use anyhow::{bail, ensure, Context, Result};
use reqwest::{
    header::{HeaderMap, HeaderName, HeaderValue, CONTENT_LENGTH, SET_COOKIE, TRANSFER_ENCODING},
    redirect, Client, Method, Url,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};
use uuid::Uuid;

const ID_CHARS: usize = 128;
const NAME_CHARS: usize = 80;
const URL_BYTES: usize = 2048;
const MAX_HEADERS: usize = 100;
const HEADER_NAME_BYTES: usize = 256;
const HEADER_VALUE_BYTES: usize = 4096;
const MAX_CONNECTIONS: usize = 100;
const VALID_TIMEOUT_MS: std::ops::RangeInclusive<u64> = 1_000..=600_000;
const DEFAULT_TIMEOUT_MS: u64 = 15_000;

const MAX_BODY: usize = 1024 * 1024;
const MAX_RESPONSE: usize = 16 * MAX_BODY;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Header {
    enabled: Option<bool>,
    key: String,
    value: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Connection {
    id: String,
    name: String,
    method: String,
    url: String,
    headers: Vec<Header>,
    body: String,
    timeout: u64,
}

impl Connection {
    fn normalize(&mut self, index: usize, sending: bool) -> Result<()> {
        if self.id.is_empty() {
            self.id = format!("http-api-{}", Uuid::new_v4());
        }
        self.id = self.id.chars().take(ID_CHARS).collect();
        self.name = self.name.trim().chars().take(NAME_CHARS).collect();
        if self.name.is_empty() {
            self.name = format!("API {}", index + 1);
        }
        self.method.make_ascii_uppercase();
        match self.method.as_str() {
            "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS" => (),
            "" => self.method = "GET".into(),
            _ if sending => bail!("不支持的 HTTP 方法"),
            _ => self.method = "GET".into(),
        }
        self.url = self.url.trim().to_owned();
        if let Ok(url) = Url::parse(&self.url) {
            ensure!(
                url.username().is_empty() && url.password().is_none(),
                "请使用请求头传递认证信息"
            );
        }
        ensure!(
            self.url.len() <= URL_BYTES && self.body.len() <= MAX_BODY,
            "URL 或请求体过长"
        );
        if !VALID_TIMEOUT_MS.contains(&self.timeout) {
            self.timeout = DEFAULT_TIMEOUT_MS;
        }
        ensure!(self.headers.len() <= MAX_HEADERS, "请求头不能超过 100 行");
        for row in &mut self.headers {
            row.enabled.get_or_insert(true);
            row.key = row.key.trim().to_owned();
            ensure!(
                row.key.len() <= HEADER_NAME_BYTES && row.value.len() <= HEADER_VALUE_BYTES,
                "请求头过长"
            );
            if !sending
                && matches!(
                    row.key.to_ascii_lowercase().as_str(),
                    "authorization" | "proxy-authorization" | "cookie" | "x-api-key"
                )
            {
                row.value.clear();
            }
        }
        self.headers
            .retain(|h| !h.key.is_empty() || !h.value.is_empty());
        Ok(())
    }

    fn request_headers(&self) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        for row in &self.headers {
            if row.enabled == Some(false) || row.key.is_empty() {
                continue;
            }
            ensure!(
                !row.value.chars().any(char::is_control),
                "请求头包含非法控制字符"
            );
            let name = HeaderName::from_bytes(row.key.as_bytes()).context("请求头名称无效")?;
            // The client computes framing from the exact bytes sent.
            if name != CONTENT_LENGTH && name != TRANSFER_ENCODING {
                headers.insert(
                    name,
                    HeaderValue::from_str(&row.value).context("请求头内容无效")?,
                );
            }
        }
        Ok(headers)
    }
}

pub fn defaults() -> Value {
    serde_json::from_str(include_str!("../../../../shared/httpApiConnections.json"))
        .expect("built-in HTTP templates")
}

pub fn normalize(input: Value) -> Result<Value> {
    ensure!(
        input.as_array().is_some_and(|a| a.len() <= MAX_CONNECTIONS),
        "API 连接列表最多保存 100 条"
    );
    let mut connections: Vec<Connection> =
        serde_json::from_value(input).context("API 连接信息无效")?;
    let mut ids = HashSet::new();
    for (index, conn) in connections.iter_mut().enumerate() {
        conn.normalize(index, false)?;
        ensure!(ids.insert(&conn.id), "API 连接标识重复");
    }
    Ok(serde_json::to_value(connections)?)
}

pub async fn send(input: Value) -> Result<Value> {
    let mut conn: Connection = serde_json::from_value(input).context("HTTP 请求参数无效")?;
    conn.normalize(0, true)?;
    let mut url = Url::parse(&conn.url).context("URL 格式无效")?;
    ensure!(
        matches!(url.scheme(), "http" | "https"),
        "仅支持 HTTP 和 HTTPS 协议"
    );
    url.set_fragment(None);
    let method = Method::from_bytes(conn.method.as_bytes())?;
    let started = Instant::now();
    let client = Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_millis(conn.timeout))
        .build()
        .context("无法创建 HTTP 客户端")?;
    let mut request = client
        .request(method.clone(), url.clone())
        .headers(conn.request_headers()?);
    if method != Method::GET && method != Method::HEAD && !conn.body.is_empty() {
        request = request.body(conn.body);
    }
    let message = |e: reqwest::Error| {
        if e.is_timeout() {
            anyhow::anyhow!("请求超时（{}ms）", conn.timeout)
        } else {
            anyhow::anyhow!("HTTP 请求失败: {}", e.without_url())
        }
    };
    let mut response = request.send().await.map_err(message)?;
    let status = response.status();
    let mut headers = json!({});
    for name in response.headers().keys() {
        let values: Vec<_> = response
            .headers()
            .get_all(name)
            .iter()
            .map(|v| String::from_utf8_lossy(v.as_bytes()))
            .collect();
        headers[name.as_str()] = if name == SET_COOKIE {
            json!(values)
        } else {
            json!(values.join(", "))
        };
    }
    let mut bytes = Vec::new();
    while let Some(part) = response.chunk().await.map_err(message)? {
        ensure!(bytes.len() + part.len() <= MAX_RESPONSE, "响应超过 16 MiB");
        bytes.extend_from_slice(&part);
    }
    Ok(json!({
        "statusCode": status.as_u16(), "statusMessage": status.canonical_reason().unwrap_or_default(),
        "headers": headers, "body": String::from_utf8_lossy(&bytes), "sizeBytes":bytes.len(),
        "durationMs":started.elapsed().as_millis(), "method":conn.method, "url":url.as_str()
    }))
}
