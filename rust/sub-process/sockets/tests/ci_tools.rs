use netnexus_socket_tools::SocketTools;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UdpSocket},
    sync::broadcast::Receiver,
    time::timeout,
};

const HOST: &str = "127.0.0.1";
const OWNER: u128 = 9;

async fn validation(tools: &SocketTools, open: &str, send: &str, close: &str) {
    for (host, port, message) in [
        ("", 80, "目标地址"),
        (HOST, 0, "端口"),
        (HOST, 70000, "端口"),
    ] {
        let err = tools
            .request(OWNER, open, json!({"host": host,"port":port}))
            .await
            .unwrap_err();
        assert!(err.contains(message), "{err}");
    }
    let missing = json!({"id":"not-exist","data":"x"});
    assert!(tools
        .request(OWNER, send, missing.clone())
        .await
        .unwrap_err()
        .contains("不存在"));
    assert_eq!(
        tools.request(OWNER, close, missing).await.unwrap(),
        json!({"id":"not-exist","closed":false})
    );
}

async fn event(rx: &mut Receiver<Value>, id: &str) -> Value {
    let data = rx.recv().await.unwrap()["data"].take();
    assert_eq!(data["id"], id);
    data
}

async fn open(
    tools: &SocketTools,
    rx: &mut Receiver<Value>,
    command: &str,
    port: u16,
    initial: &str,
) -> String {
    let state = tools
        .request(OWNER, command, json!({"host":HOST,"port":port}))
        .await
        .unwrap();
    let id = state["id"].as_str().unwrap();
    assert!(!id.is_empty());
    assert_eq!(state["state"], initial);
    assert_eq!(event(rx, id).await, state);
    id.to_owned()
}

async fn close(tools: &SocketTools, rx: &mut Receiver<Value>, protocol: &str, id: &str) {
    let args = json!({"id":id});
    let command = format!("{protocol}Close");
    assert_eq!(
        tools.request(OWNER, &command, args.clone()).await.unwrap()["closed"],
        true
    );
    assert_eq!(event(rx, id).await["state"], "closed");
    assert_eq!(tools.snapshot(OWNER)[protocol]["state"], "closed");
    assert_eq!(
        tools.request(OWNER, &command, args).await.unwrap()["closed"],
        false
    );
    assert!(!tools.running());
}

const MESSAGES: [(&str, &str, &[u8]); 2] = [
    ("ping", "utf8", b"ping"),
    ("deadbeef", "hex", &[0xde, 0xad, 0xbe, 0xef]),
];

#[tokio::test]
async fn tcp_tool_lifecycle() {
    timeout(Duration::from_secs(5), async {
        let tools = SocketTools::new();
        let mut rx = tools.subscribe(OWNER);
        validation(&tools, "tcpConnect", "tcpSend", "tcpClose").await;
        let server = TcpListener::bind((HOST, 0)).await.unwrap();
        let port = server.local_addr().unwrap().port();
        let id = open(&tools, &mut rx, "tcpConnect", port, "connecting").await;
        let (mut peer, _) = server.accept().await.unwrap();
        assert_eq!(event(&mut rx, &id).await["state"], "connected");
        assert_eq!(tools.snapshot(OWNER)["tcp"]["state"], "connected");
        for data in ["abc", "xyz"] {
            assert!(tools
                .request(
                    OWNER,
                    "tcpSend",
                    json!({"id":id,"data":data,"encoding":"hex"})
                )
                .await
                .unwrap_err()
                .contains("十六进制"));
        }
        // At the Rust send boundary empty data and missing data are rejected.
        for (data, encoding) in [(json!(""), "hex"), (Value::Null, "utf8")] {
            assert!(tools
                .request(
                    OWNER,
                    "tcpSend",
                    json!({"id":id,"data":data,"encoding":encoding})
                )
                .await
                .is_err());
        }
        let encoded: [(&str, &str, &[u8]); 4] = [
            ("hello", "utf8", b"hello"),
            ("ff00ab", "hex", &[255, 0, 171]),
            ("ff:00 ab", "hex", &[255, 0, 171]),
            ("aGVsbG8=", "base64", b"hello"),
        ];
        let mut total = 0;
        for (data, encoding, expected) in MESSAGES.into_iter().chain(encoded) {
            let reply = tools
                .request(
                    OWNER,
                    "tcpSend",
                    json!({"id":id,"data":data,"encoding":encoding}),
                )
                .await
                .unwrap();
            total += expected.len();
            assert_eq!(reply["length"], expected.len());
            assert_eq!(reply["bytesSent"], total);
            let mut bytes = vec![0; expected.len()];
            peer.read_exact(&mut bytes).await.unwrap();
            assert_eq!(bytes, expected);
            peer.write_all(&bytes).await.unwrap();
            let mut received = Vec::new();
            while received.len() < bytes.len() {
                let frame = event(&mut rx, &id).await;
                received.extend(hex::decode(frame["dataHex"].as_str().unwrap()).unwrap());
                assert!(frame["dataText"].is_string());
                assert_eq!(frame["totalReceived"], total - bytes.len() + received.len());
            }
            assert_eq!(received, expected);
        }
        close(&tools, &mut rx, "tcp", &id).await;
        drop(peer);
        drop(server);
        let id = open(&tools, &mut rx, "tcpConnect", port, "connecting").await;
        let failure = event(&mut rx, &id).await;
        assert_eq!(failure["state"], "error");
        assert!(!failure["message"].as_str().unwrap().is_empty());
        assert_eq!(event(&mut rx, &id).await["state"], "closed");
        tools.shutdown().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn udp_tool_lifecycle() {
    timeout(Duration::from_secs(5), async {
        let tools = SocketTools::new();
        let mut rx = tools.subscribe(OWNER);
        validation(&tools, "udpOpen", "udpSend", "udpClose").await;
        let server = UdpSocket::bind((HOST, 0)).await.unwrap();
        let port = server.local_addr().unwrap().port();
        let id = open(&tools, &mut rx, "udpOpen", port, "opening").await;
        let ready = event(&mut rx, &id).await;
        assert_eq!(ready["state"], "listening");
        assert!(ready["localPort"].as_u64().unwrap() > 0);
        assert_eq!(tools.snapshot(OWNER)["udp"]["state"], "listening");
        let mut buf = [0; 64];
        let mut total = 0;
        for (data, encoding, expected) in MESSAGES {
            let reply = tools
                .request(
                    OWNER,
                    "udpSend",
                    json!({"id":id,"data":data,"encoding":encoding}),
                )
                .await
                .unwrap();
            total += expected.len();
            assert_eq!(reply["length"], expected.len());
            assert_eq!(reply["bytesSent"], total);
            let (len, source) = server.recv_from(&mut buf).await.unwrap();
            assert_eq!(ready["localPort"], source.port());
            assert_eq!(&buf[..len], expected);
            server.send_to(&buf[..len], source).await.unwrap();
            let frame = event(&mut rx, &id).await;
            assert_eq!(frame["sourceAddress"], HOST);
            assert_eq!(frame["sourcePort"], port);
            assert_eq!(frame["totalReceived"], total);
            assert_eq!(frame["dataHex"], hex::encode(expected));
        }
        let other = UdpSocket::bind((HOST, 0)).await.unwrap();
        let target = other.local_addr().unwrap().port();
        tools
            .request(
                OWNER,
                "udpSend",
                json!({"id":id,"host":HOST,"port":target,"data":"override","encoding":"utf8"}),
            )
            .await
            .unwrap();
        let (len, _) = other.recv_from(&mut buf).await.unwrap();
        assert_eq!(&buf[..len], b"override");
        close(&tools, &mut rx, "udp", &id).await;
        tools.shutdown().await;
    })
    .await
    .unwrap();
}
