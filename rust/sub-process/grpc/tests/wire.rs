//! Use real HTTP/2 connections and runtime-compiled schemas. Tests deliberately
//! issue the same operations as a monitor, including inspecting the event feed.
use base64::{engine::general_purpose::STANDARD, Engine};
use netnexus_grpc::{registry::Registry, wire::Wire};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpStream},
    sync::broadcast,
    time::{sleep, timeout},
};

const LAB: &str = r#"syntax = "proto3";
package lab;
message Sample { string value = 1; }
service Device {
    rpc Read(Sample) returns (stream Sample);
    rpc Write(stream Sample) returns (Sample);
}
service Disabled { rpc Ping(Sample) returns (Sample); }
"#;

struct Fixture {
    registry: Arc<Registry>,
    wire: Wire,
    target: String,
    events: broadcast::Receiver<Value>,
}

impl Fixture {
    async fn start() -> Self {
        let reg = Registry::compile(
            &BTreeMap::from([("lab.proto".to_owned(), LAB.to_owned())]),
            &[
                "gnmi.proto".into(),
                "huawei-grpc-dialout.proto".into(),
                "huawei-telemetry.proto".into(),
                "lab.proto".into(),
            ],
            &[],
        )
        .unwrap();
        let (events, rx) = broadcast::channel(256);
        let mut f = Self {
            wire: Wire::new(events),
            registry: Arc::new(reg),
            target: String::new(),
            events: rx,
        };
        let server = f.call("startServer",json!({
            "host":"127.0.0.1","port":0,"services":["lab.Device","gnmi.gNMI","huawei_dialout.gRPCDataservice"],
            "unaryReplyTemplates":{
                "gnmi.gNMI.Capabilities":{"gNMI_version":"0.8.0","supported_encodings":["JSON","PROTO"]},
                "lab.Device.Write":{"value":"ack"}
            },
            "decodeRules":[
                {"messageType":"huawei_dialout.serviceArgs","field":"data","targetType":"telemetry.Telemetry"},
                {"messageType":"telemetry.TelemetryRowGPB","field":"content","targetType":"@proto_path"}
            ]
        })).await;
        assert!(server["boundPort"].as_u64().unwrap() > 0);
        f.target = format!("127.0.0.1:{}", server["boundPort"]);
        assert_eq!(
            f.call("getServerStatus", Value::Null).await["status"],
            server
        );
        assert!(f.wire.busy());
        f
    }

    async fn call(&self, op: &str, input: Value) -> Value {
        self.wire
            .call(op, input, Some(self.registry.clone()))
            .await
            .unwrap()
    }

    async fn rejected(&self, op: &str, input: Value) {
        self.wire
            .call(op, input, Some(self.registry.clone()))
            .await
            .unwrap_err();
    }

    async fn invoke(&self, method: &str, mut input: Value) -> Value {
        input["target"] = json!(self.target);
        input["method"] = json!(method);
        self.call("clientStartCall", input).await["id"].clone()
    }

    async fn wait(&self, op: &str, ready: impl Fn(&Value) -> bool) -> Value {
        timeout(Duration::from_secs(5), async {
            loop {
                let snapshot = self.call(op, Value::Null).await;
                if ready(&snapshot) {
                    return snapshot;
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap()
    }

    async fn done(&self, id: &Value) -> Value {
        let calls = self
            .wait("getClientCallList", |v| {
                v["list"][0]["id"] == *id && v["list"][0]["state"] != "open"
            })
            .await;
        calls["list"][0].clone()
    }
}

#[tokio::test]
async fn gnmi_capabilities_and_huawei_dialout() {
    let mut f = Fixture::start().await;
    f.rejected("startServer", json!({"port":0,"services":["gnmi.gNMI"]}))
        .await;
    let id = f
        .invoke("gnmi.gNMI.Capabilities", json!({"message":{}}))
        .await;
    let unary = f.done(&id).await;
    assert_eq!(unary["state"], "closed");
    assert_eq!(unary["statusName"], "OK");
    assert_eq!(unary["responses"], 1);
    assert_eq!(unary["requests"], 1);
    let detail = f
        .call("getMessageDetail", unary["lastResponseId"].clone())
        .await;
    assert_eq!(detail["decoded"]["gNMI_version"], "0.8.0");
    assert_eq!(
        detail["decoded"]["supported_encodings"],
        json!(["JSON", "PROTO"])
    );

    let call = f
        .invoke(
            "huawei_dialout.gRPCDataservice.dataPublish",
            json!({
                "metadata":[
                  {"key":"username","value":"admin"},
                  {"key":"authorization","value":"Bearer sensitive"},
                  {"key":"x-device-bin","value":"AQI="},
                  {"key":"ignored","value":"hidden","enabled":false}
                ]
            }),
        )
        .await;
    let telemetry = f
        .registry
        .encode(
            "telemetry.Telemetry",
            &json!({
                "node_id_str":"router-1",
                "sensor_path":"huawei-ifm:ifm/interfaces/interface",
                "proto_path":"huawei_ifm.Ifm.interfaces.interface",
                "data_gpb":{"row":[{"timestamp":"1700000000000","content":"CgFB"}]}
            }),
        )
        .unwrap();
    f.call(
        "clientSendMessage",
        json!({"callId":call,"message":{"ReqId":"7","data":STANDARD.encode(telemetry)}}),
    )
    .await;
    let streams = f
        .wait("getStreamList", |v| v["list"][0]["inbound"] == 1)
        .await;
    let stream = &streams["list"][0];
    assert_eq!(stream["canSend"], true);
    assert_eq!(stream["metadata"]["username"], "admin");
    assert_eq!(stream["metadata"]["authorization"], "[REDACTED]");
    assert_eq!(stream["metadata"]["x-device-bin"], "AQI=");
    assert!(stream["metadata"].get("ignored").is_none());
    let sid = &stream["id"];
    let records = f
        .call(
            "getMessageList",
            json!({"streamId":sid,"role":"server","keyword":"DATAPUBLISH"}),
        )
        .await;
    assert_eq!(records["total"], 1);
    assert_eq!(records["list"][0]["status"], "partial");
    let detail = f
        .call("getMessageDetail", records["list"][0]["id"].clone())
        .await;
    assert_eq!(detail["decoded"]["data"]["$type"], "telemetry.Telemetry");
    assert_eq!(
        detail["decoded"]["data"]["value"]["node_id_str"],
        "router-1"
    );
    assert_eq!(
        detail["decoded"]["data"]["value"]["data_gpb"]["row"][0]["content"],
        "0a0141"
    );
    assert_eq!(detail["warnings"].as_array().unwrap().len(), 1);
    assert!(!detail.to_string().contains("sensitive"));
    f.rejected(
        "sendStreamMessage",
        json!({"streamId":sid,"message":{"ReqId":"wrong"}}),
    )
    .await;
    f.call(
        "sendStreamMessage",
        json!({"streamId":sid,"message":{"ReqId":"7","errors":"ack"}}),
    )
    .await;
    f.wait("getClientCallList", |v| v["list"][0]["responses"] == 1)
        .await;
    f.call("clientEndCall", json!({"callId":call})).await;
    assert_eq!(f.done(&call).await["statusName"], "OK");
    assert_eq!(f.call("getStreamList", Value::Null).await["total"], 0);
    let history = f
        .call(
            "getMessageList",
            json!({"callId":call,"direction":"inbound"}),
        )
        .await;
    assert_eq!(history["total"], 1);
    assert_eq!(history["stats"]["totalSent"], 4);
    assert_eq!(history["stats"]["totalReceived"], 4);
    assert!(history["list"][0]["summary"]
        .as_str()
        .unwrap()
        .contains("\"errors\":\"ack\""));
    f.call("clearMessageHistory", Value::Null).await;
    f.rejected("getMessageDetail", detail["id"].clone()).await;
    assert_eq!(f.call("getMessageList", Value::Null).await["total"], 0);
    f.call("stopServer", Value::Null).await;
    assert!(!f.wire.busy());

    let mut kinds = Vec::new();
    while let Ok(event) = f.events.try_recv() {
        assert_eq!(event["type"], "grpc:event");
        assert!(!event.to_string().contains("sensitive"));
        let data = &event["data"];
        let kind = data["type"].as_u64().unwrap();
        if kind == 1 {
            assert!(data["stats"]["messageCount"].is_number());
            assert!(data["data"].get("decoded").is_none());
            assert!(data["data"].get("rawHex").is_none());
        }
        kinds.push(kind);
    }
    for kind in [1, 2, 3, 5, 6] {
        assert!(kinds.contains(&kind));
    }
    let id = f.invoke("gnmi.gNMI.Capabilities", json!({})).await;
    assert_eq!(f.done(&id).await["statusName"], "UNAVAILABLE");
    f.wire.shutdown().await;
}

#[tokio::test]
async fn one_directional_streams_flush_before_close() {
    let f = Fixture::start().await;
    let read = f
        .invoke("lab.Device.Read", json!({"message":{"value":"go"}}))
        .await;
    let list = f
        .wait("getStreamList", |v| v["list"][0]["inbound"] == 1)
        .await;
    let stream = &list["list"][0]["id"];
    f.rejected("clientSendMessage", json!({"callId":read,"message":{}}))
        .await;
    for value in ["one", "two"] {
        f.call(
            "sendStreamMessage",
            json!({"streamId":stream,"message":{"value":value}}),
        )
        .await;
    }
    f.call("closeStream", json!({"streamId":stream})).await;
    let call = f.done(&read).await;
    assert_eq!(call["statusName"], "OK");
    assert_eq!(call["responses"], 2);
    let page = f
        .call(
            "getMessageList",
            json!({"callId":read,"direction":"inbound","pageSize":1,"page":2}),
        )
        .await;
    assert_eq!(page["total"], 2);
    assert_eq!(page["list"][0]["summary"], r#"{"value":"one"}"#);

    let write = f
        .invoke("lab.Device.Write", json!({"message":{"value":"first"}}))
        .await;
    f.call(
        "clientSendMessage",
        json!({"callId":write,"message":{"value":"second"}}),
    )
    .await;
    let list = f
        .wait("getStreamList", |v| v["list"][0]["inbound"] == 2)
        .await;
    assert_eq!(list["list"][0]["canSend"], false);
    f.rejected(
        "sendStreamMessage",
        json!({"streamId":list["list"][0]["id"],"message":{}}),
    )
    .await;
    let half = f.call("clientEndCall", json!({"callId":write})).await;
    assert_eq!(half["canSend"], false);
    f.rejected("clientSendMessage", json!({"callId":write,"message":{}}))
        .await;
    let call = f.done(&write).await;
    assert_eq!(call["statusName"], "OK");
    assert_eq!(call["requests"], 2);
    assert_eq!(call["responses"], 1);
    let response = f
        .call("getMessageDetail", json!({"id":call["lastResponseId"]}))
        .await;
    assert_eq!(response["decoded"]["value"], "ack");
    f.wire.shutdown().await;
}

#[tokio::test]
async fn deadlines_cancel_and_shutdown_release_streams_and_bound_port() {
    let f = Fixture::start().await;
    for mut invalid in [
        json!({"maxMessageBytes":1024,"message":{"value":"a".repeat(1024)}}),
        json!({"metadata":[{"key":"grpc-timeout","value":"0"}]}),
        json!({"timeoutMs":u64::MAX}),
        json!({"tlsEnabled":true,"tlsKeyPath":"key.pem"}),
    ] {
        invalid["method"] = json!("lab.Device.Read");
        invalid["target"] = json!(f.target);
        f.rejected("clientStartCall", invalid).await;
    }
    let call = f.invoke("lab.Disabled.Ping", json!({})).await;
    assert_eq!(f.done(&call).await["statusName"], "UNIMPLEMENTED");
    let read = f.invoke("lab.Device.Read", json!({"timeoutMs":150})).await;
    assert_eq!(f.done(&read).await["statusName"], "DEADLINE_EXCEEDED");
    f.wait("getStreamList", |s| s["total"] == 0).await;
    let call = f.invoke("lab.Device.Write", json!({"timeoutMs":0})).await;
    f.wait("getStreamList", |s| s["total"] == 1).await;
    let status = f.call("clientCancelCall", json!({"callId":call})).await;
    assert_eq!(status["statusName"], "CANCELLED");
    f.wait("getStreamList", |s| s["total"] == 0).await;
    f.invoke("lab.Device.Read", json!({"timeoutMs":0})).await;
    f.wait("getStreamList", |s| s["total"] == 1).await;
    f.wire.shutdown().await;
    assert!(!f.wire.busy());
    let _rebound = TcpListener::bind(f.target).await.unwrap();
}

#[tokio::test]
async fn old_schema_outlives_selection_but_not_the_call() {
    let server = Fixture::start().await;
    let client = Wire::new(broadcast::channel(32).0);
    let registry = Arc::new(
        Registry::compile(
            &BTreeMap::from([("lab.proto".to_owned(), LAB.to_owned())]),
            &["lab.proto".into()],
            &[],
        )
        .unwrap(),
    );
    let weak = Arc::downgrade(&registry);
    let call = client
        .call(
            "clientStartCall",
            json!({"target":server.target,"method":"lab.Device.Write"}),
            Some(registry),
        )
        .await
        .unwrap();
    assert!(client.busy() && !client.listening());
    client
        .call(
            "clientSendMessage",
            json!({"callId":call["id"],"message":{"value":"old schema"}}),
            None,
        )
        .await
        .unwrap();
    client
        .call("clientEndCall", json!({"callId":call["id"]}), None)
        .await
        .unwrap();
    timeout(Duration::from_secs(5), async {
        while client.busy() || weak.upgrade().is_some() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let calls = client
        .call("getClientCallList", Value::Null, None)
        .await
        .unwrap();
    assert_eq!(calls["list"][0]["statusName"], "OK");
    client.shutdown().await;
    server.wire.shutdown().await;
}

#[tokio::test]
async fn stop_releases_idle_peer_waiting_for_http2_preface() {
    let server = Fixture::start().await;
    let mut idle = TcpStream::connect(&server.target).await.unwrap();
    // Read part of the server's initial SETTINGS frame to ensure the
    // connection was accepted, then deliberately send no client preface.
    timeout(Duration::from_secs(5), idle.read_u8())
        .await
        .unwrap()
        .unwrap();
    server.call("stopServer", Value::Null).await;
    let mut rest = Vec::new();
    timeout(Duration::from_secs(5), idle.read_to_end(&mut rest))
        .await
        .expect("TCP peer remained open after shutdown")
        .unwrap();
    server.wire.shutdown().await;
}
