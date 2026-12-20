//! CI counterparts for the Rust dial-out peer. The collector speaks HTTP/2 on
//! loopback and uses a separate, deliberately small set of Protobuf messages.
//! No Electron worker, frontend, network device or system protoc is required.
use anyhow::{Context, Result};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use http::{HeaderMap, Response};
use prost::Message;
use prost_reflect::{DescriptorPool, DynamicMessage, Kind};
use serde_json::{json, Value};
use std::{process::Stdio, time::Duration};
use tokio::{net::TcpListener, process::Command, time::timeout};

const HUAWEI: &str = "/huawei_dialout.gRPCDataservice/dataPublish";
const CISCO: &str = "/mdt_dialout.gRPCMdtDialout/MdtDialout";
const IFM: &str = "huawei_ifm.Ifm.Interfaces.Interface";
const TIMESTAMP: u64 = 1_700_000_000_000;
const SCHEMAS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/telemetry.bin"));

#[derive(Clone, PartialEq, Message)]
struct Envelope {
    #[prost(int64, tag = "1")]
    id: i64,
    #[prost(bytes = "vec", tag = "2")]
    data: Vec<u8>,
    #[prost(string, tag = "4")]
    data_json: String,
}

#[derive(Clone, PartialEq, Message)]
struct Telemetry {
    #[prost(string, tag = "1")]
    node: String,
    #[prost(string, tag = "3")]
    sensor: String,
    #[prost(uint64, tag = "4")]
    collection_id: u64,
    #[prost(uint64, tag = "6")]
    timestamp: u64,
    #[prost(message, optional, tag = "7")]
    table: Option<Table>,
    #[prost(string, tag = "13")]
    proto_path: String,
}

#[derive(Clone, PartialEq, Message)]
struct Table {
    #[prost(message, repeated, tag = "1")]
    rows: Vec<Row>,
}
#[derive(Clone, PartialEq, Message)]
struct Row {
    #[prost(uint64, tag = "1")]
    timestamp: u64,
    #[prost(bytes = "vec", tag = "11")]
    content: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
struct Interface {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(uint32, tag = "2")]
    index: u32,
    #[prost(message, optional, tag = "3")]
    dynamic: Option<Dynamic>,
}
#[derive(Clone, PartialEq, Message)]
struct Dynamic {
    #[prost(string, tag = "1")]
    status: String,
}

fn request(id: i64, path: &str, content: Vec<u8>) -> Envelope {
    let row = Row {
        timestamp: TIMESTAMP,
        content,
    };
    let data = Telemetry {
        node: "router-1".into(),
        sensor: "huawei-ifm:ifm/interfaces/interface".into(),
        timestamp: TIMESTAMP,
        proto_path: path.into(),
        table: Some(Table { rows: vec![row] }),
        ..Default::default()
    };
    Envelope {
        id,
        data: data.encode_to_vec(),
        ..Default::default()
    }
}
fn grpc_frame(message: &Envelope) -> Vec<u8> {
    let mut bytes = vec![0];
    bytes.put_u32(message.encoded_len() as u32);
    message.encode(&mut bytes).unwrap();
    bytes
}

struct Capture {
    inbound: Vec<Envelope>,
    stdout: String,
    stderr: String,
    success: bool,
}
impl Capture {
    fn replies(&self) -> Result<Vec<Value>> {
        self.stdout
            .lines()
            .filter_map(|line| line.split_once("收到服务端下发: "))
            .map(|(_, text)| Ok(serde_json::from_str(text)?))
            .collect()
    }
}
enum Reply {
    Echo,
    Payload(Vec<u8>),
    Status(&'static str),
}

async fn collect(vendor: &str, encoding: &str, count: u32, reply: Reply) -> Result<Capture> {
    timeout(Duration::from_secs(15), async {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port().to_string();
        let child = Command::new(env!("CARGO_BIN_EXE_netnexus-lab"))
            .args([
                "mock:grpc",
                "--port",
                &port,
                "--vendor",
                vendor,
                "--encoding",
                encoding,
                "--count",
                &count.to_string(),
                "--interval",
                "1",
                "--node",
                "router-1",
                "--username",
                "admin",
                "--password",
                "ci-password",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let (socket, peer) = listener.accept().await?;
        assert!(peer.ip().is_loopback());
        let mut conn = h2::server::handshake(socket).await?;
        let (req, mut respond) = conn.accept().await.context("missing gRPC request")??;
        assert_eq!(req.method(), "POST");
        assert_eq!(
            req.uri().path(),
            if vendor == "cisco" { CISCO } else { HUAWEI }
        );
        assert_eq!(req.headers()["content-type"], "application/grpc");
        assert_eq!(req.headers()["te"], "trailers");
        assert_eq!(req.headers()["username"], "admin");
        assert_eq!(req.headers()["password"], "ci-password");
        let driver = tokio::spawn(async move { while let Some(Ok(_)) = conn.accept().await {} });
        let response = Response::builder()
            .status(200)
            .header("content-type", "application/grpc")
            .body(())?;
        let mut stream = respond.send_response(response, false)?;
        let mut body = req.into_body();
        let mut input = BytesMut::new();
        let mut inbound = vec![];
        while let Some(data) = body.data().await {
            let data = data?;
            body.flow_control().release_capacity(data.len())?;
            input.extend(data);
            while input.len() >= 5 {
                assert_eq!(input[0], 0);
                let size = u32::from_be_bytes(input[1..5].try_into()?) as usize;
                if input.len() < 5 + size {
                    break;
                }
                input.advance(5);
                let msg = Envelope::decode(input.split_to(size).freeze())?;
                assert_eq!(msg.id, inbound.len() as i64 + 1);
                if matches!(reply, Reply::Echo) {
                    stream.send_data(grpc_frame(&msg).into(), false)?;
                }
                inbound.push(msg);
            }
        }
        assert!(input.is_empty());
        assert_eq!(inbound.len(), count as usize);
        let mut trailers = HeaderMap::new();
        trailers.insert("grpc-status", "0".parse()?);
        match reply {
            Reply::Echo => {}
            Reply::Status(code) => {
                trailers.insert("grpc-status", code.parse()?);
                trailers.insert("grpc-message", "denied".parse()?);
            }
            Reply::Payload(bytes) => {
                // Split the gRPC header across frames. The second HTTP/2 frame
                // can contain a tail plus the whole next Protobuf message.
                stream.send_data(Bytes::copy_from_slice(&bytes[..2]), false)?;
                stream.send_data(Bytes::copy_from_slice(&bytes[2..]), false)?;
            }
        }
        stream.send_trailers(trailers)?;
        let output = child.wait_with_output().await?;
        driver.abort();
        let stdout = String::from_utf8(output.stdout)?;
        let stderr = String::from_utf8(output.stderr)?;
        assert!(!stdout.contains("ci-password") && !stderr.contains("ci-password"));
        Ok(Capture {
            inbound,
            stdout,
            stderr,
            success: output.status.success(),
        })
    })
    .await?
}

#[tokio::test]
async fn grpc_proto_registry() -> Result<()> {
    let pool = DescriptorPool::decode(SCHEMAS)?;
    for (path, name) in [
        (HUAWEI, "huawei_dialout.serviceArgs"),
        (CISCO, "mdt_dialout.MdtDialoutArgs"),
    ] {
        let (service, method) = path[1..].split_once('/').unwrap();
        let desc = pool.get_service_by_name(service).unwrap();
        assert_eq!(desc.methods().count(), 1);
        let rpc = desc.methods().next().unwrap();
        assert!(rpc.is_client_streaming() && rpc.is_server_streaming());
        assert_eq!(rpc.name(), method);
        assert_eq!(rpc.input().full_name(), name);
        assert_eq!(rpc.output().full_name(), name);
    }
    let args = pool
        .get_message_by_name("huawei_dialout.serviceArgs")
        .unwrap();
    let data = args.get_field_by_name("data").unwrap();
    assert_eq!(data.kind(), Kind::Bytes);
    assert_eq!(data.containing_oneof().unwrap().name(), "MessageData");
    let iface = Interface {
        name: "GE0/0/1".into(),
        index: 3,
        dynamic: Some(Dynamic {
            status: "up".into(),
        }),
    };
    let binary = request(
        9,
        "huawei_ifm.Ifm.interfaces.interface",
        iface.encode_to_vec(),
    );
    let object = json!({"node_id_str":"router-1","rows":[1,2]});
    let json_msg = Envelope {
        id: 10,
        data_json: object.to_string(),
        ..Default::default()
    };
    let payload = [grpc_frame(&binary), grpc_frame(&json_msg)].concat();
    let result = collect("huawei", "gpb", 1, Reply::Payload(payload)).await?;
    assert!(result.success, "{}", result.stderr);
    let replies = result.replies()?;
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0]["ReqId"], "9");
    assert_eq!(replies[0]["MessageData"], "data");
    let data = &replies[0]["data"];
    assert_eq!(data["$type"], "telemetry.Telemetry");
    assert_eq!(data["$auto"], true);
    assert_eq!(data["$length"], binary.data.len());
    assert_eq!(data["value"]["msg_timestamp"], "1700000000000");
    assert_eq!(data["value"]["encoding"], "Encoding_GPB");
    let row = &data["value"]["data_gpb"]["row"][0]["content"];
    assert_eq!(row["$type"], IFM);
    assert_eq!(row["value"]["ifName"], "GE0/0/1");
    assert_eq!(row["value"]["ifIndex"], 3);
    assert_eq!(row["value"]["ifDynamicInfo"]["ifOperStatus"], "up");
    assert_eq!(replies[1]["ReqId"], "10");
    assert_eq!(replies[1]["MessageData"], "data_json");
    assert_eq!(replies[1]["data_json"], object);
    Ok(())
}

#[tokio::test]
async fn grpc_proto_project() -> Result<()> {
    let pool = DescriptorPool::decode(SCHEMAS)?;
    let restored = DescriptorPool::decode(pool.encode_to_vec().as_slice())?;
    let iface = restored.get_message_by_name(IFM).unwrap();
    let interfaces = iface.parent_message().unwrap();
    assert_eq!(interfaces.full_name(), "huawei_ifm.Ifm.Interfaces");
    assert_eq!(
        interfaces.parent_message().unwrap().full_name(),
        "huawei_ifm.Ifm"
    );
    assert!(interfaces.get_field_by_name("interface").unwrap().is_list());
    assert!(restored.get_message_by_name("nope.Missing").is_none());
    let result = collect("huawei", "gpb", 1, Reply::Echo).await?;
    assert!(result.success, "{}", result.stderr);
    let raw = Telemetry::decode(result.inbound[0].data.as_slice())?;
    assert_eq!(raw.node, "router-1");
    assert_eq!(raw.sensor, "huawei-ifm:ifm/interfaces/interface");
    let rows = raw.table.unwrap().rows;
    assert_eq!(rows.len(), 3);
    let replies = result.replies()?;
    for (index, row) in rows.iter().enumerate() {
        let msg = DynamicMessage::decode(iface.clone(), row.content.as_slice())?;
        let decoded = Interface::decode(msg.encode_to_vec().as_slice())?;
        let value = &replies[0]["data"]["value"]["data_gpb"]["row"][index]["content"]["value"];
        assert_eq!(value["ifName"], decoded.name);
        assert_eq!(value["ifIndex"], index + 1);
        assert_eq!(decoded.dynamic.unwrap().status, "up");
    }
    Ok(())
}

#[tokio::test]
async fn grpc_worker_lifecycle() -> Result<()> {
    let unknown = request(9, "unknown.Message", vec![0x0a, 1, 0x41]);
    let call = collect("huawei", "gpb", 2, Reply::Payload(grpc_frame(&unknown))).await?;
    assert!(call.success, "{}", call.stderr);
    assert!(call.stdout.contains("流结束: OK"));
    assert_eq!(call.inbound.len(), 2);
    let reply = &call.replies()?[0]["data"];
    assert_eq!(reply["$type"], "telemetry.Telemetry");
    assert_eq!(reply["value"]["node_id_str"], "router-1");
    assert_eq!(reply["value"]["data_gpb"]["row"][0]["content"], "0a0141");
    let clipped = collect(
        "huawei",
        "gpb",
        1,
        Reply::Payload(vec![0, 0, 0, 0, 4, 0x08]),
    )
    .await?;
    assert!(!clipped.success);
    assert!(clipped.stderr.contains("truncated gRPC message"));
    let compressed = collect("huawei", "gpb", 1, Reply::Payload(vec![1, 0, 0, 0, 0])).await?;
    assert!(!compressed.success);
    assert!(compressed.stderr.contains("unsupported gRPC compression"));
    Ok(())
}

#[tokio::test]
async fn grpc_app_runtime() -> Result<()> {
    let refused = collect("huawei", "gpb", 1, Reply::Status("7")).await?;
    assert!(!refused.success);
    assert!(refused.stderr.contains("PERMISSION_DENIED denied"));
    let restarted = collect("huawei", "json", 2, Reply::Echo).await?;
    assert!(restarted.success, "{}", restarted.stderr);
    assert_eq!(restarted.replies()?.len(), 2);
    for (i, msg) in restarted.inbound.iter().enumerate() {
        assert!(msg.data.is_empty());
        let data: Value = serde_json::from_str(&msg.data_json)?;
        assert_eq!(data["node_id_str"], "router-1");
        assert_eq!(data["collection_id"], i + 1);
        assert_eq!(data["encoding"], "Encoding_JSON");
    }
    let cisco = collect("cisco", "gpb", 2, Reply::Echo).await?;
    assert!(cisco.success, "{}", cisco.stderr);
    assert_eq!(cisco.replies()?.len(), 2);
    for (i, reply) in cisco.replies()?.iter().enumerate() {
        assert_eq!(reply["data"]["$type"], "cisco_telemetry.Telemetry");
        let data = &reply["data"]["value"];
        assert_eq!(data["node_id_str"], "router-1");
        assert_eq!(data["collection_id"], (i + 1).to_string());
        assert_eq!(
            data["data_gpbkv"][0]["fields"][1]["fields"][0]["uint64_value"],
            ((i + 1) * 100).to_string()
        );
    }
    Ok(())
}
