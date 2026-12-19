use netnexus_syslog::{Config, Syslog};
use serde_json::{json, Value};
use std::{
    net::{Ipv4Addr, Ipv6Addr},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::broadcast::Receiver,
    time::timeout,
};

const V4: Ipv4Addr = Ipv4Addr::LOCALHOST;
const V6: Ipv6Addr = Ipv6Addr::LOCALHOST;
const DEADLINE: Duration = Duration::from_secs(3);

async fn available_config() -> Config {
    for _ in 0..20 {
        let tcp = TcpListener::bind((V4, 0)).await.unwrap();
        let port = tcp.local_addr().unwrap().port();
        if UdpSocket::bind((V4, port)).await.is_ok() {
            return Config {
                port,
                max_message_length: 128,
                ..Config::default()
            };
        }
    }
    panic!("no available port");
}

async fn next(rx: &mut Receiver<Value>, kind: u8) -> Value {
    let event = timeout(DEADLINE, rx.recv())
        .await
        .expect("missing event")
        .unwrap();
    assert_eq!(event["type"], kind, "{event}");
    event
}

#[tokio::test]
async fn udp_records_keep_details_and_broadcast_summaries() {
    let syslog = Syslog::loopback();
    let mut rx = syslog.subscribe();
    let mut config = available_config().await;
    config.enable_tcp = false;
    let address = (V4, config.port);
    let result = syslog.start(config.clone()).await.unwrap();
    assert_eq!(result["port"], config.port);
    assert_eq!(next(&mut rx, 2).await["data"]["status"], "running");
    assert!(!syslog.snapshot().await["ipv6"]["tcp"].as_bool().unwrap());
    let sender = UdpSocket::bind((V4, 0)).await.unwrap();
    let msg = "<165>1 2003-10-11T22:14:15.003Z mymachine evntslog 8710 ID47 [exampleSDID@32473 iut=\"3\"] application event";
    sender.send_to(msg.as_bytes(), address).await.unwrap();
    let first = next(&mut rx, 1).await;
    assert_eq!(first["data"]["transport"], "UDP");
    assert_eq!(first["data"]["clientAddress"], "127.0.0.1");
    assert_eq!(
        first["data"]["clientPort"],
        sender.local_addr().unwrap().port()
    );
    assert_eq!(first["data"]["summary"], "application event");
    assert!(first["data"].get("rawMessage").is_none());
    assert_eq!(first["stats"]["lastSeverity"], "notice");
    assert_eq!(first["stats"]["lastFacility"], "local4");
    assert_eq!(syslog.snapshot().await["stats"], first["stats"]);
    let detail = syslog.detail(1).await.unwrap();
    assert_eq!(detail["structuredData"], "[exampleSDID@32473 iut=\"3\"]");
    assert_eq!(detail["syslogTimestamp"], "2003-10-11T22:14:15.003Z");
    assert_eq!(detail["timestamp"], detail["receivedAt"]);
    assert_eq!(detail["rawMessage"], msg);

    sender.send_to(&[b'x'; 256], address).await.unwrap();
    let truncated = next(&mut rx, 1).await;
    assert_eq!(truncated["data"]["byteLength"], 256);
    assert_eq!(truncated["data"]["status"], "truncated");
    assert_eq!(
        syslog.detail(2).await.unwrap()["rawMessage"],
        "x".repeat(128)
    );

    sender.send_to(b"raw\xff", address).await.unwrap();
    let invalid = next(&mut rx, 1).await;
    assert_eq!(invalid["data"]["status"], "invalid");
    assert_eq!(syslog.detail(3).await.unwrap()["parseError"], "缺少PRI字段");
    let page = syslog.list(json!({"page": 2, "pageSize": 1})).await;
    assert_eq!(page["total"], 3);
    assert_eq!(page["list"][0], truncated["data"]);

    syslog.clear().await;
    let cleared = next(&mut rx, 3).await;
    assert_eq!(cleared["stats"]["totalReceived"], 3);
    assert_eq!(cleared["stats"]["lastClient"], "-");
    assert_eq!(syslog.list(json!({})).await["total"], 0);
    assert!(syslog.detail(1).await.is_none());
    syslog.stop().await.unwrap();
    let stopped = next(&mut rx, 2).await;
    assert_eq!(stopped["data"]["totalReceived"], 3);
    assert_eq!(stopped["data"]["status"], "stopped");
}

#[tokio::test]
async fn tcp_partial_coalesced_and_mixed_frames_and_eof() {
    let syslog = Syslog::loopback();
    let mut config = available_config().await;
    config.enable_udp = false;
    syslog.start(config.clone()).await.unwrap();
    let mut rx = syslog.subscribe();
    let mut stream = TcpStream::connect((V4, config.port)).await.unwrap();
    let body = "<14>1 - host app - - - 你好\nhello";
    let bytes = format!("{} {body}", body.len());
    for chunk in bytes.as_bytes().chunks(3) {
        stream.write_all(chunk).await.unwrap();
    }
    stream
        .write_all(b"<34>Oct 11 22:14:15 mymachine su[123]: hello\r\n\0<13>third\0<11>pending")
        .await
        .unwrap();
    stream.shutdown().await.unwrap();
    for (index, summary) in ["你好 hello", "hello", "third", "pending"]
        .iter()
        .enumerate()
    {
        let event = next(&mut rx, 1).await;
        assert_eq!(event["data"]["transport"], "TCP");
        assert_eq!(event["data"]["summary"], *summary);
        assert_eq!(event["data"]["id"], index + 1);
    }
    assert_eq!(syslog.detail(1).await.unwrap()["message"], "你好\nhello");
    assert_eq!(syslog.detail(2).await.unwrap()["procId"], "123");
    syslog.stop().await.unwrap();
}

#[tokio::test]
async fn tcp_invalid_length_only_closes_the_offending_connection() {
    let syslog = Syslog::loopback();
    let config = available_config().await;
    syslog.start(config.clone()).await.unwrap();
    let mut rx = syslog.subscribe();
    let mut healthy = TcpStream::connect((V4, config.port)).await.unwrap();
    for bad in [b"0 ".as_slice(), b"129 "] {
        let mut invalid = TcpStream::connect((V4, config.port)).await.unwrap();
        invalid.write_all(bad).await.unwrap();
        assert_eq!(next(&mut rx, 1).await["data"]["status"], "error");
        let mut buffer = [0];
        assert_eq!(
            timeout(DEADLINE, invalid.read(&mut buffer))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    }
    healthy.write_all(&[b'z'; 150]).await.unwrap();
    healthy.write_all(b"\n<13>live\n").await.unwrap();
    assert_eq!(next(&mut rx, 1).await["data"]["status"], "truncated");
    assert_eq!(next(&mut rx, 1).await["data"]["summary"], "live");
    syslog.stop().await.unwrap();
}

#[tokio::test]
async fn bind_rollback_concurrent_start_live_client_stop_and_restart() {
    let syslog = Syslog::loopback();
    let config = available_config().await;
    let address = (V4, config.port);
    let listener = TcpListener::bind(address).await.unwrap();
    let mut rx = syslog.subscribe();
    assert!(syslog
        .start(config.clone())
        .await
        .unwrap_err()
        .contains("TCP"));
    assert_eq!(syslog.snapshot().await["running"], false);
    assert!(rx.try_recv().is_err());
    // The UDP socket acquired before the failed TCP bind must already be closed.
    let probe = UdpSocket::bind(address).await.unwrap();
    drop(probe);
    drop(listener);
    let (left, right) = tokio::join!(syslog.start(config.clone()), syslog.start(config.clone()));
    assert_ne!(left.is_ok(), right.is_ok());
    assert_eq!(next(&mut rx, 2).await["data"]["status"], "running");

    let mut peer = TcpStream::connect(address).await.unwrap();
    peer.write_all(b"<1>before restart\n").await.unwrap();
    assert_eq!(next(&mut rx, 1).await["data"]["id"], 1);
    timeout(DEADLINE, syslog.stop()).await.unwrap().unwrap();
    assert_eq!(next(&mut rx, 2).await["data"]["status"], "stopped");
    assert_eq!(
        timeout(DEADLINE, peer.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    assert!(syslog.detail(1).await.is_none());
    assert_eq!(syslog.snapshot().await["stats"]["messageCount"], 0);

    syslog.start(config).await.unwrap();
    assert_eq!(next(&mut rx, 2).await["data"]["totalReceived"], 0);
    assert_eq!(syslog.snapshot().await["stats"]["totalReceived"], 0);
    let mut new_peer = TcpStream::connect(address).await.unwrap();
    new_peer.write_all(b"<1>after restart\n").await.unwrap();
    assert_eq!(next(&mut rx, 1).await["data"]["summary"], "after restart");
    syslog.stop().await.unwrap();
}

#[tokio::test]
async fn ipv6_when_supported_and_fallback_when_busy() {
    let (Ok(udp6), Ok(tcp6)) = (
        UdpSocket::bind((V6, 0)).await,
        TcpListener::bind((V6, 0)).await,
    ) else {
        return;
    };
    let syslog = Syslog::loopback();
    let config = available_config().await;
    let v6 = (V6, config.port);
    drop(tcp6);
    syslog.start(config.clone()).await.unwrap();
    let mut rx = syslog.subscribe();
    assert_eq!(
        syslog.snapshot().await["ipv6"],
        json!({"udp":true,"tcp":true})
    );
    udp6.send_to(b"<10>hello", v6).await.unwrap();
    assert_eq!(next(&mut rx, 1).await["data"]["ipVersion"], "IPv6");
    let mut peer = TcpStream::connect(v6).await.unwrap();
    peer.write_all(b"<10>world\n").await.unwrap();
    assert_eq!(next(&mut rx, 1).await["data"]["ipVersion"], "IPv6");
    syslog.stop().await.unwrap();

    let _busy = UdpSocket::bind(v6).await.unwrap();
    syslog.start(config.clone()).await.unwrap();
    assert_eq!(syslog.snapshot().await["ipv6"]["udp"], false);
    let mut rx = syslog.subscribe();
    let udp4 = UdpSocket::bind((V4, 0)).await.unwrap();
    udp4.send_to(b"<1>fallback", (V4, config.port))
        .await
        .unwrap();
    assert_eq!(next(&mut rx, 1).await["data"]["summary"], "fallback");
    syslog.stop().await.unwrap();
}

#[tokio::test]
async fn dropped_stop_request_still_drains_before_restart() {
    let syslog = Syslog::loopback();
    let config = available_config().await;
    syslog.start(config.clone()).await.unwrap();
    let mut events = syslog.subscribe();
    // Poll stop once, then simulate a disconnected caller dropping the response.
    tokio::select! {
        biased;
        result = syslog.stop() => result.map(|_| ()).unwrap(),
        _ = std::future::ready(()) => {}
    }
    timeout(DEADLINE, syslog.start(config))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next(&mut events, 2).await["data"]["status"], "stopped");
    assert_eq!(next(&mut events, 2).await["data"]["status"], "running");
    syslog.stop().await.unwrap();
}
