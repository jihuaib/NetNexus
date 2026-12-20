//! One transport per independent invocation. Dropping the request sender
//! half-closes the upload; only cancellation or the final status ends the call.
use super::{
    history::{now, Event, Payload},
    protocol::{code_name, metadata, request_metadata, Raw},
    *,
};
use http::uri::{Authority, PathAndQuery};
use std::time::Instant;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{
    client::Grpc, codec::CompressionEncoding, metadata::MetadataMap,
    transport::Endpoint as ChannelEndpoint, Code, Request, Status,
};

const MAX_CLIENT_CALLS: usize = 200;
// The largest grpc-timeout unit is hours, with up to eight digits.
const MAX_GRPC_TIMEOUT: Duration = Duration::from_secs(99_999_999 * 60 * 60);

pub(super) struct Call {
    pub(super) view: Value,
    sender: Option<Sender>,
    cancel: CancellationToken,
    started: Instant,
}

impl Call {
    fn open(&self) -> bool {
        self.view["state"] == "open"
    }
    fn snapshot(&self) -> Value {
        let mut snapshot = self.view.clone();
        if self.open() {
            snapshot["durationMs"] = json!(self.started.elapsed().as_millis());
        }
        snapshot["canSend"] = json!(self.sender.is_some());
        snapshot
    }
}

fn call_id(input: &Value) -> u64 {
    number(&input["callId"]).unwrap_or_default()
}

impl State {
    pub(super) fn active_calls(&self) -> usize {
        self.calls.values().filter(|c| c.open()).count()
    }
    pub(super) fn calls(&self) -> Value {
        let list: Vec<_> = self.calls.values().rev().map(Call::snapshot).collect();
        json!({"list":list,"total":list.len()})
    }
    fn emit_call(&self, id: u64) -> Value {
        let snapshot = self.calls[&id].snapshot();
        self.emit(Event::ClientCallUpdated, snapshot.clone());
        snapshot
    }
    fn trim_calls(&mut self) {
        while self.calls.len() > MAX_CLIENT_CALLS {
            let Some(id) = self
                .calls
                .iter()
                .find_map(|(&id, call)| (!call.open()).then_some(id))
            else {
                break;
            };
            self.calls.remove(&id);
        }
    }
    fn open_call(&mut self, id: u64) -> Result<&mut Call> {
        self.calls
            .get_mut(&id)
            .filter(|c| c.open())
            .ok_or_else(|| anyhow!("调用不存在或已结束"))
    }

    fn finish(&mut self, id: u64, status: Status, local: bool) {
        let Ok(call) = self.open_call(id) else { return };
        let code = status.code();
        let details = status.message();
        let failed = code != Code::Ok && !local;
        call.sender = None;
        let v = &mut call.view;
        v["state"] = json!(if failed { "error" } else { "closed" });
        v["durationMs"] = json!(call.started.elapsed().as_millis());
        v["reason"] = json!(details);
        v["endedAt"] = json!(now());
        v["statusCode"] = json!(code as i32);
        v["statusName"] = json!(code_name(code));
        v["statusDetails"] = json!(details);
        v["trailers"] = metadata(status.metadata());
        // The generic metadata filter excludes transport fields. Preserve an
        // actual peer status for the Trailers tab, never synthesize a local one.
        if let Some(value) = status
            .metadata()
            .get("grpc-status")
            .and_then(|v| v.to_str().ok())
        {
            v["trailers"]["grpc-status"] = json!(value);
        }
        if failed {
            v["lastError"] = json!({"code":code as i32,"codeName":code_name(code),"details":details,"metadata":v["trailers"]});
        }
        self.emit_call(id);
    }

    pub(super) fn send_client(&mut self, input: &Value) -> Result<Value> {
        let id = call_id(input);
        let call = self.open_call(id)?;
        let object = message(input);
        let sender = call
            .sender
            .as_ref()
            .ok_or_else(|| anyhow!("不支持继续发送消息或发送已结束"))?;
        let raw = sender.write(&object)?;
        let ep = sender.endpoint.clone();
        let summary = self.record(&ep, &raw, Payload::sent(object), Value::Null);
        self.emit_call(id);
        Ok(summary)
    }

    pub(super) fn end_call(&mut self, input: &Value) -> Result<Value> {
        let id = call_id(input);
        self.open_call(id)?.sender = None;
        Ok(self.emit_call(id))
    }
    pub(super) fn cancel_call(&mut self, input: &Value) -> Result<Value> {
        let id = call_id(input);
        let call = self.calls.get(&id).ok_or_else(|| anyhow!("调用不存在"))?;
        if call.open() {
            call.cancel.cancel();
            self.finish(id, Status::cancelled("本地取消"), true);
        }
        Ok(self.calls[&id].snapshot())
    }
}

struct Invocation {
    channel: ChannelEndpoint,
    request: Request<ReceiverStream<Bytes>>,
    endpoint: Endpoint,
    rules: Value,
    state: Shared,
}

impl Invocation {
    async fn execute(self) -> Result<Status, Status> {
        let ep = &self.endpoint;
        let id = ep.call.expect("client endpoint");
        let channel = self
            .channel
            .connect()
            .await
            .map_err(|e| Status::unavailable(format!("连接 {} 失败: {e}", ep.peer)))?;
        let mut grpc = Grpc::new(channel)
            .max_encoding_message_size(ep.limit)
            .max_decoding_message_size(ep.limit)
            .accept_compressed(CompressionEncoding::Gzip)
            .accept_compressed(CompressionEncoding::Deflate);
        grpc.ready()
            .await
            .map_err(|e| Status::unavailable(e.to_string()))?;
        let path = PathAndQuery::try_from(method_path(&ep.method))
            .map_err(|_| Status::invalid_argument("无效的 gRPC 方法"))?;
        // Using the streaming entry point for all cardinalities keeps response
        // headers separate from trailers, including on unary RPCs.
        let response = grpc.streaming(self.request, path, Raw).await?;
        {
            let mut state = self.state.lock().unwrap();
            if let Ok(call) = state.open_call(id) {
                call.view["responseMetadata"] = metadata(response.metadata());
                state.emit_call(id);
            }
        }
        let mut body = response.into_inner();
        let mut received = false;
        while let Some(raw) = body.message().await? {
            if received && !ep.method.is_server_streaming() {
                return Err(Status::internal("设备返回了多条非流式响应"));
            }
            let payload = Payload::decode(ep, &raw, &self.rules);
            let mut state = self.state.lock().unwrap();
            if state.open_call(id).is_err() {
                return Err(Status::cancelled("本地取消"));
            }
            state.record(ep, &raw, payload, Value::Null);
            state.emit_call(id);
            received = true;
        }
        if !received && !ep.method.is_server_streaming() {
            return Err(Status::internal("设备未返回响应消息"));
        }
        let mut status = Status::ok("");
        if let Some(trailers) = body.trailers().await? {
            *status.metadata_mut() = trailers;
        }
        Ok(status)
    }
}

fn channel(target: &str, input: &Value) -> Result<ChannelEndpoint> {
    let secure = input["tlsEnabled"] == true;
    let scheme = if secure { "https" } else { "http" };
    let authority = target
        .strip_prefix("dns:///")
        .or_else(|| target.strip_prefix("dns:"))
        .or_else(|| target.strip_prefix(if secure { "https://" } else { "http://" }))
        .or_else(|| target.strip_prefix(if secure { "grpcs://" } else { "grpc://" }))
        .unwrap_or(target);
    ensure!(
        !authority.contains('@') && !authority.is_empty(),
        "目标地址无效"
    );
    let authority = authority
        .parse::<Authority>()
        .map_err(|_| anyhow!("目标地址格式应为 host:port"))?;
    let mut channel = ChannelEndpoint::from_shared(format!("{scheme}://{authority}"))?;
    if secure {
        channel = channel.tls_config(tls::client(input)?)?;
        let name = text(&input["tlsServerName"]);
        if !name.is_empty() {
            ensure!(!name.contains('@'), "TLS Server Name 无效");
            let origin = http::Uri::builder()
                .scheme(scheme)
                .authority(name)
                .path_and_query("/")
                .build()?;
            channel = channel.origin(origin);
        }
    }
    Ok(channel)
}

impl Wire {
    pub(super) fn start_call(&self, mut input: Value, registry: Arc<Registry>) -> Result<Value> {
        let name = text(&input["method"]);
        ensure!(!name.is_empty(), "请选择要调用的方法");
        let method = registry.method(name.trim_start_matches('.'))?;
        let target = input["target"]
            .as_str()
            .unwrap_or(DEFAULT_TARGET)
            .trim()
            .to_owned();
        ensure!(!target.is_empty(), "目标地址不能为空");
        let limit = message_limit(&input)?;
        let channel = channel(&target, &input)?;
        let metadata: MetadataMap = request_metadata(&input["metadata"])?;
        let timeout_ms = number(&input["timeoutMs"]).unwrap_or(DEFAULT_DEADLINE_MS);
        let timeout = Duration::from_millis(timeout_ms);
        ensure!(timeout <= MAX_GRPC_TIMEOUT, "调用超时时间过长");
        let streaming = method.is_client_streaming();
        let (tx, rx) = mpsc::channel(SEND_QUEUE_DEPTH);
        let mut request = Request::new(ReceiverStream::new(rx));
        *request.metadata_mut() = metadata;
        if !timeout.is_zero() {
            request.set_timeout(timeout);
        }
        let cancel = self.shutdown.child_token();
        let mut state = self.shared.lock().unwrap();
        ensure!(!cancel.is_cancelled(), "gRPC 进程正在停止");
        state.call_id += 1;
        let id = state.call_id;
        let ep = Endpoint {
            registry,
            method,
            peer: target,
            call: Some(id),
            stream: None,
            limit,
        };
        let object = message(&input);
        let first = if !streaming || object.as_object().is_some_and(|o| !o.is_empty()) {
            let raw = ep.encode(&object)?;
            tx.try_send(raw.clone())
                .map_err(|_| anyhow!("调用已关闭"))?;
            Some(raw)
        } else {
            None
        };
        let view = json!({
            "id":id,"target":ep.peer,"tlsEnabled":input["tlsEnabled"]==true,
            "fullName":ep.method.full_name(),"kind":method_kind(&ep.method),"requestType":ep.method.input().full_name(),
            "responseType":ep.method.output().full_name(),"state":"open","startedAt":now(),"endedAt":"-",
            "reason":"","requests":0,"responses":0,"statusCode":null,"statusName":"","statusDetails":"",
            "responseMetadata":{},"trailers":{},"lastResponseId":null,"lastError":null
        });
        let sender = streaming.then(|| Sender {
            endpoint: ep.clone(),
            messages: tx,
        });
        state.calls.insert(
            id,
            Call {
                sender,
                view,
                started: Instant::now(),
                cancel: cancel.clone(),
            },
        );
        state.trim_calls();
        if let Some(raw) = first {
            state.record(&ep, &raw, Payload::sent(object), Value::Null);
        }
        let initial = state.emit_call(id);
        let job = Invocation {
            channel,
            request,
            endpoint: ep,
            rules: input["decodeRules"].take(),
            state: self.shared.clone(),
        };
        let shared = self.shared.clone();
        self.clients.spawn(async move {
            let (status, local) = tokio::select! {
                biased;
                _ = cancel.cancelled() => (Status::cancelled("本地取消"), true),
                _ = tokio::time::sleep(timeout), if !timeout.is_zero() =>
                    (Status::deadline_exceeded("调用超时"), false),
                result = job.execute() => (result.unwrap_or_else(|s| s), false),
            };
            shared.lock().unwrap().finish(id, status, local);
        });
        Ok(initial)
    }
}
