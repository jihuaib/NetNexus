//! Bidirectional gRPC dial-out with the bundled Huawei and Cisco schemas.
use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use h2::{RecvStream, SendStream};
use http::{HeaderMap, HeaderValue, Request};
use prost::Message;
use prost_reflect::{DescriptorPool, DynamicMessage, SerializeOptions};
use serde_json::{json, Value};
use std::{future::poll_fn, time::Duration};
use tokio::{net::TcpStream, time::sleep};

const SCHEMAS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/telemetry.bin"));
const END_GRACE: Duration = Duration::from_millis(300);
const GRPC_HEADER: usize = 1 + size_of::<u32>();
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const NO_COMPRESSION: u8 = 0;
const STATUSES: [&str; 17] = [
    "OK",
    "CANCELLED",
    "UNKNOWN",
    "INVALID_ARGUMENT",
    "DEADLINE_EXCEEDED",
    "NOT_FOUND",
    "ALREADY_EXISTS",
    "PERMISSION_DENIED",
    "RESOURCE_EXHAUSTED",
    "FAILED_PRECONDITION",
    "ABORTED",
    "OUT_OF_RANGE",
    "UNIMPLEMENTED",
    "INTERNAL",
    "UNAVAILABLE",
    "DATA_LOSS",
    "UNAUTHENTICATED",
];

struct Options<'a> {
    host: &'a str,
    port: u16,
    vendor: String,
    encoding: String,
    interval: u64,
    count: u64,
    node: &'a str,
    username: &'a str,
    password: &'a str,
}
impl Options<'_> {
    fn cisco(&self) -> bool {
        self.vendor == "cisco"
    }
    fn service(&self) -> &'static str {
        if self.cisco() {
            "mdt_dialout.gRPCMdtDialout"
        } else {
            "huawei_dialout.gRPCDataservice"
        }
    }
    fn envelope(&self) -> &'static str {
        if self.cisco() {
            "mdt_dialout.MdtDialoutArgs"
        } else {
            "huawei_dialout.serviceArgs"
        }
    }
}
pub fn run(args: &[String]) -> Result<()> {
    let mut opt = Options {
        host: "127.0.0.1",
        port: 57400,
        vendor: "huawei".into(),
        encoding: "gpb".into(),
        interval: 5000,
        count: 0,
        node: "mock-router",
        username: "admin",
        password: "admin",
    };
    let mut args = args.iter();
    while let Some(key) = args.next() {
        if matches!(key.as_str(), "--help" | "-h") {
            print!("{}", include_str!("help/grpc.txt"));
            return Ok(());
        }
        let value = args.next().with_context(|| format!("参数缺少值: {key}"))?;
        match key.as_str() {
            "--host" => opt.host = value,
            "--port" => opt.port = value.parse()?,
            "--vendor" => opt.vendor = value.to_lowercase(),
            "--encoding" => opt.encoding = value.to_lowercase(),
            "--interval" => opt.interval = value.parse::<i64>()?.max(0) as u64,
            "--count" => opt.count = value.parse::<i64>()?.max(0) as u64,
            "--node" => opt.node = value,
            "--username" => opt.username = value,
            "--password" => opt.password = value,
            _ => bail!("未知参数: {key}"),
        }
    }
    crate::transfer_utils::run(dial(&opt))
}

fn encode(pool: &DescriptorPool, name: &str, value: Value) -> Result<Vec<u8>> {
    let descriptor = pool
        .get_message_by_name(name)
        .with_context(|| format!("unknown proto {name}"))?;
    Ok(DynamicMessage::deserialize(descriptor, value)?.encode_to_vec())
}

fn payload(pool: &DescriptorPool, opt: &Options<'_>, n: u64, now: i64) -> Result<Vec<u8>> {
    let envelope = if opt.cisco() {
        let telemetry = encode(
            pool,
            "cisco_telemetry.Telemetry",
            json!({
                "node_id_str":opt.node,"subscription_id_str":"sub-ifstats",
                "encoding_path":"Cisco-IOS-XR-infra-statsd-oper:infra-statistics/interfaces/interface/latest/generic-counters",
                "collection_id":n,"collection_start_time":now-10,"msg_timestamp":now,"collection_end_time":now,
                "data_gpbkv":[{"timestamp":now,"fields":[
                    {"name":"keys","fields":[{"name":"interface-name","string_value":"GigabitEthernet0/0/0/0"}]},
                    {"name":"content","fields":[
                        {"name":"packets-received","uint64_value":100*n},{"name":"bytes-received","uint64_value":6400*n},
                        {"name":"packets-sent","uint64_value":90*n},{"name":"input-errors","uint32_value":u32::from(n.is_multiple_of(5))}
                    ]}
                ]}]
            }),
        )?;
        json!({"ReqId":n,"data":STANDARD.encode(telemetry)})
    } else {
        let mut rows = Vec::new();
        for (i, name) in ["GigabitEthernet0/0/1", "GigabitEthernet0/0/2", "LoopBack0"]
            .into_iter()
            .enumerate()
        {
            let interface = json!({
                "ifName":name,"ifIndex":i+1,
                "ifDynamicInfo":{"ifOperStatus":if i==1 && n.is_multiple_of(4){"down"}else{"up"},"ifPhyStatus":"up"},
                "ifStatistics":{"receiveByte":(1000*n+i as u64).to_string(),"sendByte":(800*n+i as u64).to_string(),
                    "receivePacket":(10*n).to_string(),"sendPacket":(8*n).to_string()}
            });
            let content = if opt.encoding == "json" {
                interface
            } else {
                Value::String(STANDARD.encode(encode(
                    pool,
                    "huawei_ifm.Ifm.Interfaces.Interface",
                    interface,
                )?))
            };
            rows.push(json!({"timestamp":now,"content":content}));
        }
        let mut data = json!({"node_id_str":opt.node,"subscription_id_str":"sub-ifm","sensor_path":"huawei-ifm:ifm/interfaces/interface",
            "collection_id":n,"msg_timestamp":now,"data_gpb":{"row":rows}});
        if opt.encoding == "json" {
            data["encoding"] = json!("Encoding_JSON");
            json!({"ReqId":n,"data_json":data.to_string()})
        } else {
            let extra = json!({"proto_path":"huawei_ifm.Ifm.interfaces.interface","collection_start_time":now-10,
                "collection_end_time":now/1000,"current_period":(opt.interval/1000).max(1),"product_name":"NetNexus-Mock",
                "encoding":"Encoding_GPB","software_version":"1.0.0"});
            data.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let mut telemetry = encode(pool, "telemetry.Telemetry", data)?;
            // protobufjs emits the explicitly supplied GPB enum even when its value
            // is zero. Prost elides proto3 defaults, changing reported byte counts.
            let encoding = pool
                .get_message_by_name("telemetry.Telemetry")
                .and_then(|d| d.get_field_by_name("encoding"))
                .context("missing encoding field")?;
            if let prost_reflect::Value::EnumNumber(number) = encoding.default_value() {
                prost::encoding::int32::encode(encoding.number(), &number, &mut telemetry);
            }
            json!({"ReqId":n,"data":STANDARD.encode(telemetry)})
        }
    };
    encode(pool, opt.envelope(), envelope)
}

fn decode(pool: &DescriptorPool, opt: &Options<'_>, raw: &[u8]) -> Result<Value> {
    let envelope = pool
        .get_message_by_name(opt.envelope())
        .context("missing envelope")?;
    let telemetry = if opt.cisco() {
        "cisco_telemetry.Telemetry"
    } else {
        "telemetry.Telemetry"
    };
    expand(&envelope, raw, telemetry)
}

// Preserve the registry's JSON representation including oneof discriminators,
// byte lengths and nested Huawei interface messages on the return stream.
fn expand(desc: &prost_reflect::MessageDescriptor, raw: &[u8], telemetry: &str) -> Result<Value> {
    let message = DynamicMessage::decode(desc.clone(), raw)?;
    let style = SerializeOptions::new()
        .use_proto_field_name(true)
        .skip_default_fields(false);
    let mut json = message.serialize_with_options(serde_json::value::Serializer, &style)?;
    expand_fields(desc, &mut json, telemetry)?;
    Ok(json)
}

fn expand_fields(
    desc: &prost_reflect::MessageDescriptor,
    json: &mut Value,
    inner: &str,
) -> Result<()> {
    use prost_reflect::Kind;
    let inner = match json.get("proto_path").and_then(Value::as_str) {
        Some(path) if path.eq_ignore_ascii_case("huawei_ifm.Ifm.interfaces.interface") => {
            "huawei_ifm.Ifm.Interfaces.Interface"
        }
        Some(_) => "",
        None => inner,
    };
    for field in desc.fields() {
        let name = field.name();
        if let Some(group) = field.containing_oneof() {
            if json.get(name).is_none() {
                continue;
            }
            json[group.name()] = json!(name);
        }
        let value = &mut json[name];
        match field.kind() {
            Kind::Message(child) if !field.is_map() => {
                if let Some(items) = value.as_array_mut() {
                    for item in items {
                        expand_fields(&child, item, inner)?;
                    }
                } else if value.is_object() {
                    expand_fields(&child, value, inner)?;
                }
            }
            Kind::String => {
                if let Some(text) = value.as_str() {
                    if let Ok(parsed @ (Value::Object(_) | Value::Array(_))) =
                        serde_json::from_str(text)
                    {
                        *value = parsed;
                    }
                }
            }
            Kind::Bytes => {
                let Some(text) = value.as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let bytes = STANDARD.decode(text)?;
                if matches!(bytes.first(), Some(b'{' | b'[')) {
                    if let Ok(parsed) = serde_json::from_slice::<Value>(&bytes) {
                        *value = parsed;
                        continue;
                    }
                }
                if let Some(target) = desc.parent_pool().get_message_by_name(inner) {
                    if let Ok(decoded) = expand(&target, &bytes, "") {
                        *value = json!({"$type":inner,"$length":bytes.len(),"$auto":true,"value":decoded});
                        continue;
                    }
                }
                *value = json!(hex::encode(bytes));
            }
            _ => {}
        }
    }
    Ok(())
}
async fn publish(
    mut stream: SendStream<Bytes>,
    pool: &DescriptorPool,
    opt: &Options<'_>,
) -> Result<()> {
    let mut count = 0;
    loop {
        count += 1;
        let raw = payload(pool, opt, count, chrono::Utc::now().timestamp_millis())?;
        let mut packet = BytesMut::with_capacity(GRPC_HEADER + raw.len());
        packet.put_u8(NO_COMPRESSION);
        packet.put_u32(u32::try_from(raw.len())?);
        packet.extend(&raw);
        while !packet.is_empty() {
            stream.reserve_capacity(packet.len());
            let capacity = poll_fn(|cx| stream.poll_capacity(cx))
                .await
                .context("gRPC request stream closed")??;
            let chunk = packet.split_to(capacity.min(packet.len())).freeze();
            stream.send_data(chunk, false)?;
        }
        println!(
            "[mock {}] 已上报 #{count} ({} bytes)",
            opt.vendor,
            raw.len()
        );
        let last = opt.interval == 0 || (opt.count > 0 && count >= opt.count);
        tokio::select! {
            result=tokio::signal::ctrl_c()=>{result?;println!("[mock {}] 结束发送",opt.vendor);break;}
            _=sleep(if last {END_GRACE}else{Duration::from_millis(opt.interval)})=>if last{break},
        }
    }
    stream.send_data(Bytes::new(), true)?;
    Ok(())
}

fn status(headers: &HeaderMap, opt: &Options<'_>) -> Result<()> {
    let code = headers
        .get("grpc-status")
        .context("missing gRPC status")?
        .to_str()?
        .parse::<usize>()?;
    let details = headers
        .get("grpc-message")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let name = STATUSES.get(code).unwrap_or(&"UNKNOWN");
    println!("[mock {}] 流结束: {name} {details}", opt.vendor);
    if code != 0 {
        bail!("[mock {}] 流错误: {name} {details}", opt.vendor)
    }
    Ok(())
}

async fn receive(
    response: h2::client::ResponseFuture,
    pool: &DescriptorPool,
    opt: &Options<'_>,
) -> Result<()> {
    let response = response.await?;
    ensure!(
        response.status() == http::StatusCode::OK,
        "gRPC HTTP {}",
        response.status()
    );
    if response.headers().contains_key("grpc-status") {
        return status(response.headers(), opt);
    }
    let mut body: RecvStream = response.into_body();
    let mut buffer = BytesMut::new();
    while let Some(frame) = body.data().await {
        let frame = frame?;
        body.flow_control().release_capacity(frame.len())?;
        buffer.extend(frame);
        while buffer.len() >= GRPC_HEADER {
            let mut header = &buffer[..GRPC_HEADER];
            ensure!(
                header.get_u8() == NO_COMPRESSION,
                "unsupported gRPC compression"
            );
            let n = header.get_u32() as usize;
            ensure!(n <= MAX_RESPONSE_BYTES, "gRPC response too large");
            if buffer.len() < GRPC_HEADER + n {
                break;
            }
            buffer.advance(GRPC_HEADER);
            let raw = buffer.split_to(n);
            println!(
                "[mock {}] 收到服务端下发: {}",
                opt.vendor,
                decode(pool, opt, &raw)?
            );
        }
    }
    ensure!(buffer.is_empty(), "truncated gRPC message");
    status(
        &body.trailers().await?.context("missing gRPC trailers")?,
        opt,
    )
}

async fn dial(opt: &Options<'_>) -> Result<()> {
    let pool = DescriptorPool::decode(SCHEMAS)?;
    let service = pool
        .get_service_by_name(opt.service())
        .context("missing service")?;
    let method = service.methods().next().context("missing method")?;
    let route = format!("/{}/{}", service.full_name(), method.name());
    let host = if opt.host.contains(':') && !opt.host.starts_with('[') {
        format!("[{}]", opt.host)
    } else {
        opt.host.to_owned()
    };
    let target = format!("{host}:{}", opt.port);
    println!(
        "[mock {}] 连接 {target}，方法 {route}，编码 {}",
        opt.vendor, opt.encoding
    );
    let socket = TcpStream::connect(target.as_str()).await?;
    let (sender, conn) = h2::client::handshake(socket).await?;
    let driver = tokio::spawn(conn);
    let mut request = Request::post(format!("http://{target}{route}"))
        .header("content-type", "application/grpc")
        .header("te", "trailers")
        .body(())?;
    for (key, value) in [("username", opt.username), ("password", opt.password)] {
        let mut header =
            HeaderValue::from_str(value).map_err(|_| anyhow!("invalid {key} metadata"))?;
        header.set_sensitive(true);
        request.headers_mut().insert(key, header);
    }
    let (response, stream) = sender.ready().await?.send_request(request, false)?;
    let response = receive(response, &pool, opt);
    tokio::pin!(response);
    let result = tokio::select! {
        done=&mut response=>done,
        sent=publish(stream,&pool,opt)=>{sent?;response.await},
    };
    driver.abort();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(vendor: &str, encoding: &str) -> Options<'static> {
        Options {
            host: "127.0.0.1",
            port: 57400,
            vendor: vendor.into(),
            encoding: encoding.into(),
            interval: 5000,
            count: 1,
            node: "mock-router",
            username: "demo",
            password: "demo",
        }
    }

    #[test]
    fn bidirectional_reports_expand_nested_data_and_preserve_oneofs() {
        let pool = DescriptorPool::decode(SCHEMAS).unwrap();
        for (vendor, encoding) in [("huawei", "gpb"), ("huawei", "json"), ("cisco", "gpb")] {
            let opt = options(vendor, encoding);
            let raw = payload(&pool, &opt, 4, 1_750_000_000_000).unwrap();
            let message = decode(&pool, &opt, &raw).unwrap();
            assert_eq!(message["ReqId"], "4");
            if opt.cisco() {
                let report = &message["data"]["value"];
                assert_eq!(report["node_id"], "node_id_str");
                let content = &report["data_gpbkv"][0]["fields"][1]["fields"];
                assert_eq!(content[0]["uint64_value"], "400");
                assert_eq!(content[3]["uint32_value"], 0);
            } else {
                let interface = if encoding == "json" {
                    assert_eq!(message["MessageData"], "data_json");
                    &message["data_json"]["data_gpb"]["row"][1]["content"]
                } else {
                    assert_eq!(message["MessageData"], "data");
                    assert_eq!(message["data"]["value"]["encoding"], "Encoding_GPB");
                    &message["data"]["value"]["data_gpb"]["row"][1]["content"]["value"]
                };
                assert_eq!(interface["ifDynamicInfo"]["ifOperStatus"], "down");
                assert_eq!(interface["ifStatistics"]["receiveByte"], "4001");
            }
        }
    }
}
