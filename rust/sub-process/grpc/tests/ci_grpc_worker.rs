//! Rust counterpart to test/ci/grpc_worker_lifecycle.js. Use the public
//! worker commands, broadcasts and the real HTTP/2 client and listener.
use base64::{engine::general_purpose::STANDARD, Engine};
use netnexus_contracts::grpc::{EVENT, EVENT_CLEARED, EVENT_SERVER};
use netnexus_grpc::{
    registry::{builtin_source, Registry},
    Grpc,
};
use serde_json::{json, Value};
use std::{collections::BTreeMap, time::Duration};
use tokio::{sync::broadcast::Receiver, time::timeout};

const HUAWEI: &str = "huawei_dialout.gRPCDataservice.dataPublish";
const CAPS: &str = "gnmi.gNMI.Capabilities";
const TELEMETRY: &str = "telemetry.Telemetry";
const STREAM_UPDATED: u64 = 5;
const CLIENT_CALL_UPDATED: u64 = 6;

async fn call(worker: &Grpc, op: &'static str, input: Value) -> Value {
    let reply = worker.execute(op, input).await;
    assert_eq!(reply["status"], "success", "{op}: {reply}");
    reply["data"].clone()
}

async fn event(
    rx: &mut Receiver<Value>,
    kind: u64,
    seconds: u64,
    accept: impl Fn(&Value) -> bool,
) -> Value {
    timeout(Duration::from_secs(seconds), async {
        loop {
            let record = rx.recv().await.unwrap();
            assert_eq!(record["type"], EVENT);
            let frame = &record["data"];
            if frame["type"] == kind && accept(&frame["data"]) {
                return frame["data"].clone();
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing event {kind}"))
}

fn row(registry: &Registry) -> String {
    STANDARD.encode(registry.encode(TELEMETRY,&json!({
        "node_id_str":"router-1","sensor_path":"huawei-ifm:ifm/interfaces/interface",
        "proto_path":"huawei_ifm.Ifm.interfaces.interface",
        "data_gpb":{"row":[{"timestamp":"1700000000000","content":STANDARD.encode([0x0a,0x01,0x41])}]}
    })).unwrap())
}

#[tokio::test]
async fn grpc_worker_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let worker = Grpc::open(dir.path().into(), true).await.unwrap();
    let mut events = worker.subscribe();
    let not_ready = worker
        .execute("startServer", json!({"port":0,"services":["x.Y"]}))
        .await;
    assert_eq!(not_ready["status"], "error");
    assert!(not_ready["msg"].as_str().unwrap().contains("请先编译"));
    let paths = [
        "huawei-grpc-dialout.proto",
        "huawei-telemetry.proto",
        "gnmi.proto",
    ]
    .map(str::to_owned);
    let files: BTreeMap<_, _> = paths
        .iter()
        .map(|p| (p.clone(), builtin_source(p).unwrap().to_owned()))
        .collect();
    let status = call(
        &worker,
        "compileProtos",
        json!({"filePaths":paths,"files":files,"includeDirs":[],"revision":0}),
    )
    .await;
    assert_eq!(status["compiled"], true);
    let template = call(
        &worker,
        "getMessageTemplate",
        json!({"typeName":"gnmi.GetRequest"}),
    )
    .await;
    assert!(template["template"]["path"].is_array());
    let registry = Registry::compile(&files, &paths, &[]).unwrap();
    let started=call(&worker,"startServer",json!({
        "host":"127.0.0.1","port":0,"services":["huawei_dialout.gRPCDataservice","gnmi.gNMI"],
        "decodeRules":[
            {"messageType":"huawei_dialout.serviceArgs","field":"data","targetType":TELEMETRY},
            {"messageType":"huawei_dialout.serviceArgs","field":"data_json","targetType":"@json"},
            {"messageType":"telemetry.TelemetryRowGPB","field":"content","targetType":"@proto_path"}
        ],
        "unaryReplyTemplates":{(CAPS):{"gNMI_version":"0.8.0","supported_encodings":["JSON","PROTO"]}}
    })).await;
    let port = started["boundPort"].as_u64().unwrap();
    assert!((1..=65535).contains(&port));
    event(&mut events, EVENT_SERVER, 5, |v| v["status"] == "running").await;
    let duplicate = worker
        .execute("startServer", json!({"port":0,"services":["gnmi.gNMI"]}))
        .await;
    assert_eq!(duplicate["status"], "error");
    let target = format!("127.0.0.1:{port}");
    let unary = call(
        &worker,
        "clientStartCall",
        json!({
            "target":target,"method":CAPS,"message":{},"timeoutMs":5000
        }),
    )
    .await;
    event(&mut events, CLIENT_CALL_UPDATED, 5, |v| {
        v["id"] == unary["id"] && v["state"] != "open"
    })
    .await;
    let calls = call(&worker, "getClientCallList", json!({})).await;
    let completed = calls["list"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == unary["id"])
        .unwrap();
    assert_eq!(completed["state"], "closed");
    assert_eq!(completed["statusName"], "OK");
    assert_eq!(completed["responses"], 1);
    let response = call(
        &worker,
        "getMessageDetail",
        completed["lastResponseId"].clone(),
    )
    .await;
    assert_eq!(response["decoded"]["gNMI_version"], "0.8.0");
    assert_eq!(
        response["decoded"]["supported_encodings"],
        json!(["JSON", "PROTO"])
    );
    let bidi = call(
        &worker,
        "clientStartCall",
        json!({"target":target,"method":HUAWEI,
        "metadata":[{"key":"username","value":"admin"}]}),
    )
    .await;
    call(
        &worker,
        "clientSendMessage",
        json!({"callId":bidi["id"],"message":{"ReqId":"7","data":row(&registry)}}),
    )
    .await;
    event(&mut events, STREAM_UPDATED, 5, |v| v["fullName"] == HUAWEI).await;
    event(
        &mut events,
        netnexus_contracts::grpc::EVENT_MESSAGE,
        5,
        |v| v["role"] == "server" && v["fullName"] == HUAWEI && v["direction"] == "inbound",
    )
    .await;
    let streams = call(&worker, "getStreamList", json!({})).await;
    assert_eq!(streams["total"], 1);
    let stream = &streams["list"][0];
    assert_eq!(stream["inbound"], 1);
    assert_eq!(stream["fullName"], HUAWEI);
    assert_eq!(stream["metadata"]["username"], "admin");
    assert_eq!(stream["canSend"], true);
    let list = call(
        &worker,
        "getMessageList",
        json!({"page":1,"pageSize":50,"role":"server"}),
    )
    .await;
    let inbound = list["list"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["direction"] == "inbound" && m["streamId"] == stream["id"])
        .unwrap();
    assert_eq!(inbound["status"], "partial");
    let detail = call(&worker, "getMessageDetail", inbound["id"].clone()).await;
    let decoded = &detail["decoded"]["data"];
    assert_eq!(decoded["$type"], TELEMETRY);
    assert_eq!(decoded["value"]["node_id_str"], "router-1");
    assert_eq!(decoded["value"]["data_gpb"]["row"][0]["content"], "0a0141");
    assert_eq!(detail["warnings"].as_array().unwrap().len(), 1);
    call(
        &worker,
        "sendStreamMessage",
        json!({"streamId":stream["id"],"message":{"ReqId":"7","errors":"ack"}}),
    )
    .await;
    event(&mut events, CLIENT_CALL_UPDATED, 5, |v| {
        v["id"] == bidi["id"] && v["responses"] == 1
    })
    .await;
    let list = call(
        &worker,
        "getMessageList",
        json!({"page":1,"pageSize":50,"role":"client"}),
    )
    .await;
    let downlink = list["list"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["direction"] == "inbound" && m["callId"] == bidi["id"])
        .unwrap();
    assert!(downlink["summary"]
        .as_str()
        .unwrap()
        .contains(r#""errors":"ack""#));
    let invalid = worker
        .execute(
            "sendStreamMessage",
            json!({"streamId":stream["id"],"message":{"ReqId":"not-a-number"}}),
        )
        .await;
    assert_eq!(invalid["status"], "error");
    assert!(
        invalid["msg"].as_str().unwrap().contains("校验失败"),
        "{invalid}"
    );
    call(&worker, "clientEndCall", json!({"callId":bidi["id"]})).await;
    let ended = event(&mut events, CLIENT_CALL_UPDATED, 5, |v| {
        v["id"] == bidi["id"] && v["state"] != "open"
    })
    .await;
    assert_eq!(ended["statusName"], "OK");
    assert_eq!(ended["responses"], 1);
    assert_eq!(call(&worker, "getStreamList", json!({})).await["total"], 0);
    call(&worker, "clearMessageHistory", json!({})).await;
    let cleared = call(&worker, "getMessageList", json!({"page":1,"pageSize":10})).await;
    assert_eq!(cleared["total"], 0);
    event(&mut events, EVENT_CLEARED, 5, |_| true).await;
    call(&worker, "stopServer", json!({})).await;
    event(&mut events, EVENT_SERVER, 5, |v| v["status"] == "stopped").await;
    let failed = call(
        &worker,
        "clientStartCall",
        json!({"target":target,"method":CAPS,"message":{},"timeoutMs":1500}),
    )
    .await;
    let error = event(&mut events, CLIENT_CALL_UPDATED, 10, |v| {
        v["id"] == failed["id"] && v["state"] == "error"
    })
    .await;
    assert!(!error["statusName"].as_str().unwrap().is_empty());
    worker.shutdown().await;
}
