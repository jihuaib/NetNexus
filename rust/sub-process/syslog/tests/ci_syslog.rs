use netnexus_syslog::{event, Config, Syslog};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    time::timeout,
};

#[tokio::test]
async fn syslog_parser() {
    let server = Syslog::loopback();
    let address = UdpSocket::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    server
        .start(Config {
            port: address.port(),
            enable_tcp: false,
            ..Config::default()
        })
        .await
        .unwrap();
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut events = server.subscribe();
    let cases = [
        (
            "<34>Oct 11 22:14:15 mymachine su[123]: failed password for root",
            json!({"format":"RFC3164","priority":34,"facilityName":"auth","severityName":"critical",
           "syslogTimestamp":"Oct 11 22:14:15","hostname":"mymachine","appName":"su","procId":"123","message":"failed password for root"}),
        ),
        (
            r#"<165>1 2003-10-11T22:14:15.003Z mymachine evntslog 8710 ID47 [exampleSDID@32473 iut="3"] application event"#,
            json!({"format":"RFC5424","priority":165,"facilityName":"local4","severityName":"notice","version":1,
           "syslogTimestamp":"2003-10-11T22:14:15.003Z","hostname":"mymachine","appName":"evntslog","procId":"8710",
           "msgId":"ID47","structuredData":r#"[exampleSDID@32473 iut="3"]"#,"message":"application event"}),
        ),
        (
            "<14>1 2026-06-13T10:00:00Z host app - - - service started",
            json!({"format":"RFC5424","facilityName":"user","severityName":"info","structuredData":"-","message":"service started"}),
        ),
        (
            "message without priority",
            json!({"format":"RAW","priority":null,"parseError":"缺少PRI字段","message":"message without priority"}),
        ),
        (
            "<13>Jun 13 08:00:01 host app: hello\n",
            json!({"format":"RFC3164","facilityName":"user","severityName":"notice","message":"hello"}),
        ),
    ];
    for (payload, expected) in cases {
        socket.send_to(payload.as_bytes(), address).await.unwrap();
        let event = timeout(Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap();
        let detail = server
            .detail(event["data"]["id"].as_u64().unwrap())
            .await
            .unwrap();
        for (field, want) in expected.as_object().unwrap() {
            assert_eq!(detail.get(field), Some(want), "{field} in {payload}");
        }
    }
    server.stop().await.unwrap();
}

#[tokio::test]
async fn syslog_tcp_lifecycle() {
    timeout(Duration::from_secs(5), async {
        let server = Syslog::loopback();
        let addr = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap();
        server
            .start(Config {
                port: addr.port(),
                enable_udp: false,
                enable_tcp: true,
                max_message_length: 2048,
            })
            .await
            .unwrap();
        let mut events = server.subscribe();
        let mut first = TcpStream::connect(addr).await.unwrap();
        first
            .write_all(b"<13>Jun 13 08:00:01 host app: pending")
            .await
            .unwrap();
        first.shutdown().await.unwrap();
        let entry = events.recv().await.unwrap();
        assert_eq!(entry["type"], event::MESSAGE_RECEIVED);
        assert_eq!(entry["data"]["transport"], "TCP");
        assert_eq!(entry["data"]["summary"], "pending");
        assert_eq!(first.read(&mut [0]).await.unwrap(), 0);
        assert_eq!(server.list(json!({})).await["total"], 1);
        let mut second = TcpStream::connect(addr).await.unwrap();
        second.write_all(b"old message\n").await.unwrap();
        assert_eq!(
            events.recv().await.unwrap()["type"],
            event::MESSAGE_RECEIVED
        );
        assert_eq!(server.stop().await.unwrap(), Value::Null);
        assert_eq!(second.read(&mut [0]).await.unwrap(), 0);
        assert_eq!(server.list(json!({})).await["total"], 0);
        let status = events.recv().await.unwrap();
        assert_eq!(status["type"], event::SERVER_STATUS);
        assert_eq!(status["data"]["status"], "stopped");
        assert!(TcpStream::connect(addr).await.is_err());
    })
    .await
    .unwrap();
}
