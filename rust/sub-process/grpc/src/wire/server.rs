//! One Tonic service dispatches by descriptor, just as generated services
//! dispatch by path. Each open HTTP/2 stream owns its queue and cleanup guard.
use super::{
    history::{now, Event, Payload},
    protocol::{metadata, Raw},
    *,
};
use std::{collections::HashMap, convert::Infallible, io::ErrorKind, pin::Pin};
use tokio::{net::TcpListener, task::JoinHandle};
use tonic::{
    body::Body, codec::CompressionEncoding, server::Grpc, transport::Server, Request, Response,
    Status, Streaming,
};
use tower::service_fn;

type Responses = Pin<Box<dyn tokio_stream::Stream<Item = Result<Bytes, Status>> + Send>>;

pub(super) struct Listener {
    cancel: CancellationToken,
    force_close: CancellationToken,
    task: JoinHandle<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.force_close.cancel();
    }
}

pub(super) struct Stream {
    pub(super) view: Value,
    sender: Option<Sender>,
    cancel: CancellationToken,
}

impl State {
    pub(super) fn streams(&self) -> Value {
        let list: Vec<_> = self.streams.values().map(|stream| &stream.view).collect();
        json!({"list":list,"total":list.len()})
    }

    pub(super) fn send_server(&mut self, input: &Value) -> Result<Value> {
        let id = number(&input["streamId"]).unwrap_or_default();
        let stream = self
            .streams
            .get(&id)
            .ok_or_else(|| anyhow!("流不存在或已关闭"))?;
        let sender = stream
            .sender
            .as_ref()
            .ok_or_else(|| anyhow!("该方法不支持服务端主动发送消息"))?;
        let object = message(input);
        let raw = sender.write(&object)?;
        let ep = sender.endpoint.clone();
        let summary = self.record(&ep, &raw, Payload::sent(object), Value::Null);
        self.emit(Event::StreamUpdated, self.streams[&id].view.clone());
        Ok(summary)
    }

    fn finish_stream(&mut self, id: u64, reason: &str, failed: bool) {
        if let Some(mut stream) = self.streams.remove(&id) {
            stream.cancel.cancel();
            stream.view["endedAt"] = json!(now());
            stream.view["reason"] = json!(reason);
            stream.view["state"] = json!(if failed { "error" } else { "closed" });
            stream.view["canSend"] = json!(false);
            self.emit(Event::StreamUpdated, stream.view);
        }
    }
    pub(super) fn close_stream(&mut self, id: u64) -> Result<()> {
        ensure!(self.streams.contains_key(&id), "流不存在或已关闭");
        self.finish_stream(id, "服务端关闭", false);
        Ok(())
    }
    fn close_streams(&mut self) {
        while let Some((&id, _)) = self.streams.first_key_value() {
            self.finish_stream(id, "服务器停止", false);
        }
    }
}

struct StreamGuard {
    shared: Shared,
    id: u64,
    cancel: CancellationToken,
}

impl StreamGuard {
    fn finish(&self, reason: &str, failed: bool) {
        self.shared
            .lock()
            .unwrap()
            .finish_stream(self.id, reason, failed);
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.finish("连接关闭", false)
    }
}

struct Service {
    shared: Shared,
    cancel: CancellationToken,
    registry: Arc<Registry>,
    methods: HashMap<String, MethodDescriptor>,
    rules: Value,
    templates: Value,
    limit: usize,
}

impl Service {
    async fn route(
        self: Arc<Self>,
        req: http::Request<Body>,
    ) -> Result<http::Response<Body>, Infallible> {
        if req.method() != http::Method::POST
            || !req
                .headers()
                .get(http::header::CONTENT_TYPE)
                .is_some_and(|v| v.as_bytes().starts_with(b"application/grpc"))
        {
            return Ok(Status::invalid_argument("需要 gRPC POST 请求").into_http());
        }
        let Some(method) = self.methods.get(req.uri().path()).cloned() else {
            return Ok(Status::unimplemented("未托管该 gRPC 方法").into_http());
        };
        let mut grpc = Grpc::new(Raw)
            .max_encoding_message_size(self.limit)
            .max_decoding_message_size(self.limit)
            .accept_compressed(CompressionEncoding::Gzip)
            .accept_compressed(CompressionEncoding::Deflate);
        let cancel = self.cancel.clone();
        let ep = Endpoint {
            registry: self.registry.clone(),
            method,
            peer: String::new(),
            stream: None,
            call: None,
            limit: self.limit,
        };
        let handler = Handler {
            service: self,
            ep,
            metadata: Value::Null,
        };
        let dispatch = async {
            let method = &handler.ep.method;
            match (method.is_client_streaming(), method.is_server_streaming()) {
                (false, false) => {
                    grpc.unary(service_fn(move |req| handler.clone().unary(req)), req)
                        .await
                }
                (false, true) => {
                    grpc.server_streaming(
                        service_fn(move |req| handler.clone().server_stream(req)),
                        req,
                    )
                    .await
                }
                (true, false) => {
                    grpc.client_streaming(
                        service_fn(move |req| handler.clone().client_stream(req)),
                        req,
                    )
                    .await
                }
                (true, true) => {
                    grpc.streaming(service_fn(move |req| handler.clone().bidi(req)), req)
                        .await
                }
            }
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Ok(Status::unavailable("服务器停止").into_http()),
            response = dispatch => Ok(response),
        }
    }
}

#[derive(Clone)]
struct Handler {
    service: Arc<Service>,
    ep: Endpoint,
    metadata: Value,
}

impl Handler {
    fn request<T>(&mut self, request: Request<T>) -> T {
        self.ep.peer = request
            .remote_addr()
            .map(|addr| addr.to_string())
            .unwrap_or_else(|| "-".to_owned());
        self.metadata = metadata(request.metadata());
        request.into_inner()
    }

    fn register(&mut self) -> Result<(StreamGuard, mpsc::Receiver<Bytes>), Status> {
        let shared = self.service.shared.clone();
        let mut state = shared.lock().unwrap();
        if self.service.cancel.is_cancelled() {
            return Err(Status::unavailable("服务器停止"));
        }
        state.stream_id += 1;
        let id = state.stream_id;
        self.ep.stream = Some(id);
        let m = &self.ep.method;
        let view = json!({
            "id":id,"service":m.parent_service().full_name(),"method":m.name(),"fullName":m.full_name(),
            "kind":method_kind(m),"requestType":m.input().full_name(),"responseType":m.output().full_name(),
            "peer":self.ep.peer,"metadata":self.metadata,"state":"open","reason":"",
            "startedAt":now(),"endedAt":"-","inbound":0,"outbound":0,"canSend":m.is_server_streaming()
        });
        let (tx, rx) = mpsc::channel(SEND_QUEUE_DEPTH);
        let sender = m.is_server_streaming().then(|| Sender {
            endpoint: self.ep.clone(),
            messages: tx,
        });
        let cancel = self.service.cancel.child_token();
        state.streams.insert(
            id,
            Stream {
                sender,
                cancel: cancel.clone(),
                view: view.clone(),
            },
        );
        state.emit(Event::StreamUpdated, view);
        drop(state);
        Ok((StreamGuard { shared, id, cancel }, rx))
    }

    fn inbound(&self, raw: Bytes) -> Result<(), Status> {
        let service = &self.service;
        let payload = Payload::decode(&self.ep, &raw, &service.rules);
        let error = payload.invalid();
        let mut state = service.shared.lock().unwrap();
        if service.cancel.is_cancelled()
            || self
                .ep
                .stream
                .is_some_and(|id| !state.streams.contains_key(&id))
        {
            return Err(Status::cancelled("流已关闭"));
        }
        state.record(&self.ep, &raw, payload, self.metadata.clone());
        if error {
            return Err(Status::invalid_argument("无法解析请求 protobuf"));
        }
        Ok(())
    }

    fn reply(&self) -> Result<Response<Bytes>, Status> {
        let method = self.ep.method.full_name();
        let templates = &self.service.templates;
        let object = templates
            .get(method)
            .or_else(|| templates.get(format!(".{method}")))
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        let raw = self
            .ep
            .encode(&object)
            .map_err(|e| Status::internal(e.to_string()))?;
        self.service.shared.lock().unwrap().record(
            &self.ep,
            &raw,
            Payload::sent(object),
            Value::Null,
        );
        Ok(Response::new(raw))
    }

    async fn unary(mut self, req: Request<Bytes>) -> Result<Response<Bytes>, Status> {
        let raw = self.request(req);
        self.inbound(raw)?;
        self.reply()
    }

    async fn server_stream(mut self, req: Request<Bytes>) -> Result<Response<Responses>, Status> {
        let raw = self.request(req);
        let (guard, mut rx) = self.register()?;
        self.inbound(raw)?;
        let responses = async_stream::stream! {
            while let Some(bytes) = rx.recv().await {
                yield Ok(bytes);
            }
            drop(guard);
        };
        Ok(Response::new(Box::pin(responses)))
    }

    async fn receive(&self, inbound: &mut Streaming<Bytes>) -> Result<Option<()>, Status> {
        inbound
            .message()
            .await?
            .map(|bytes| self.inbound(bytes))
            .transpose()
    }

    async fn client_stream(
        mut self,
        req: Request<Streaming<Bytes>>,
    ) -> Result<Response<Bytes>, Status> {
        let mut inbound = self.request(req);
        let (guard, _) = self.register()?;
        let upload = async {
            while self.receive(&mut inbound).await?.is_some() {}
            self.reply()
        };
        let reply = tokio::select! {
            biased;
            _ = guard.cancel.cancelled() => return Err(Status::cancelled("流已关闭")),
            result = upload => result,
        };
        match &reply {
            Ok(_) => guard.finish("客户端已结束发送", false),
            Err(e) => guard.finish(e.message(), true),
        }
        reply
    }

    async fn bidi(mut self, req: Request<Streaming<Bytes>>) -> Result<Response<Responses>, Status> {
        let mut inbound = self.request(req);
        let (guard, mut rx) = self.register()?;
        let responses = async_stream::stream! {
            loop {
                tokio::select! {
                    biased;
                    sent = rx.recv() => match sent {
                        Some(bytes) => yield Ok(bytes),
                        None => break,
                    },
                    received = self.receive(&mut inbound) => match received {
                        Ok(Some(())) => continue,
                        Ok(None) => {
                            guard.finish("客户端已结束发送", false);
                            while let Ok(bytes) = rx.try_recv() {
                                yield Ok(bytes);
                            }
                            break;
                        },
                        Err(e) => {
                            guard.finish(e.message(), true);
                            yield Err(e);
                            break;
                        }
                    }
                }
            }
        };
        Ok(Response::new(Box::pin(responses)))
    }
}

fn hosted(
    registry: &Registry,
    services: &Value,
) -> Result<(HashMap<String, MethodDescriptor>, Vec<Value>)> {
    let mut methods = HashMap::new();
    let mut list = Vec::new();
    for service in services.as_array().into_iter().flatten() {
        let name = text(service).trim_start_matches('.');
        if name.is_empty() || list.iter().any(|v: &Value| v["fullName"] == name) {
            continue;
        }
        let Some(desc) = registry.pool().get_service_by_name(name) else {
            let names = registry
                .pool()
                .services()
                .map(|s| s.full_name().to_owned())
                .collect::<Vec<_>>();
            bail!("当前编译结果中不存在服务 {name}（可用：{}），请重新编译包含该服务的 proto 或取消勾选",names.join("、"))
        };
        let mut names = Vec::new();
        for method in desc.methods() {
            names.push(method.full_name().to_owned());
            methods.insert(method_path(&method), method);
        }
        list.push(json!({"fullName":name,"methods":names}));
    }
    ensure!(!list.is_empty(), "请至少选择一个要托管的 gRPC 服务");
    Ok((methods, list))
}

impl Wire {
    pub(super) async fn start_server(
        &self,
        mut input: Value,
        registry: Arc<Registry>,
    ) -> Result<Value> {
        let mut handle = self.listener.lock().await;
        ensure!(!self.shutdown.is_cancelled(), "gRPC 进程正在停止");
        ensure!(handle.is_none(), "gRPC 服务器已经启动");
        let host = text(&input["host"]);
        let host = if host.is_empty() { DEFAULT_HOST } else { host }.to_owned();
        let port = input
            .get("port")
            .map(|v| {
                number(v)
                    .and_then(|p| u16::try_from(p).ok())
                    .ok_or_else(|| anyhow!("监听端口范围应为 0-65535"))
            })
            .transpose()?
            .unwrap_or(DEFAULT_PORT);
        let limit = message_limit(&input)?;
        let (methods, services) = hosted(&registry, &input["services"])?;
        let secure = input["tlsEnabled"] == true;
        let mut server = Server::builder();
        if secure {
            server = server.tls_config(tls::server(&input)?)?;
        }
        let address = host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(&host);
        let listener = TcpListener::bind((address, port))
            .await
            .map_err(|e| match e.kind() {
                ErrorKind::AddrInUse => anyhow!("gRPC 服务器启动失败：{port} 端口已被占用"),
                ErrorKind::PermissionDenied => anyhow!("绑定 {port} 端口需要管理员/root 权限"),
                _ => anyhow!("gRPC 服务器启动失败：{e}"),
            })?;
        let bound = listener.local_addr()?.port();
        let cancel = self.shutdown.child_token();
        let service = Arc::new(Service {
            shared: self.shared.clone(),
            cancel: cancel.clone(),
            registry,
            methods,
            rules: input["decodeRules"].take(),
            templates: input["unaryReplyTemplates"].take(),
            limit,
        });
        let status = self.shared.lock().unwrap().started(json!({
            "status":"running","host":host,"port":port,"boundPort":bound,"tlsEnabled":secure,
            "services":services,"startedAt":now(),
        }));
        let signal = cancel.clone();
        let force_close = CancellationToken::new();
        let incoming = incoming::incoming(listener, signal.clone(), force_close.clone());
        let task = tokio::spawn(async move {
            let endpoints = service_fn(move |req| service.clone().route(req));
            let _ = server
                .serve_with_incoming_shutdown(endpoints, incoming, signal.cancelled_owned())
                .await;
        });
        *handle = Some(Listener {
            cancel,
            force_close,
            task,
        });
        Ok(status)
    }

    pub(super) async fn stop_server(&self) {
        let mut handle = self.listener.lock().await;
        if let Some(mut listener) = handle.take() {
            listener.cancel.cancel();
            self.shared.lock().unwrap().close_streams();
            if tokio::time::timeout(SHUTDOWN_GRACE, &mut listener.task)
                .await
                .is_err()
            {
                listener.force_close.cancel();
                let _ = (&mut listener.task).await;
            }
            self.shared.lock().unwrap().stopped();
        }
    }
}
