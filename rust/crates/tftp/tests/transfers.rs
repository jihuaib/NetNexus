use netnexus_tftp::{Config, Tftp};
use serde_json::{json, Value};
use std::{fs, net::SocketAddr, time::Duration};
use tempfile::TempDir;
use tokio::{net::UdpSocket, sync::broadcast, time::timeout};

fn config(root: &TempDir) -> Config {
    let probe = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    Config {
        port: probe.local_addr().unwrap().port(),
        root_dir: root.path().to_str().unwrap().to_owned(),
        block_size: 8,
        timeout: 1,
        retries: 1,
        ..Default::default()
    }
}

async fn receive(client: &UdpSocket) -> (Vec<u8>, SocketAddr) {
    let mut data = vec![0; 65535];
    let (count, addr) = timeout(Duration::from_secs(3), client.recv_from(&mut data))
        .await
        .unwrap()
        .unwrap();
    data.truncate(count);
    (data, addr)
}

async fn exchange(client: &UdpSocket, target: SocketAddr, packet: &[u8]) -> (Vec<u8>, SocketAddr) {
    client.send_to(packet, target).await.unwrap();
    receive(client).await
}

async fn event(events: &mut broadcast::Receiver<Value>, kind: u8, status: &str) -> Value {
    timeout(Duration::from_secs(5), async {
        loop {
            let item = events.recv().await.unwrap();
            if item["type"] == kind && (status.is_empty() || item["data"]["status"] == status) {
                return item;
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn options_transfer_ids_repeated_data_and_empty_final_block() {
    let root = tempfile::tempdir().unwrap();
    let cfg = config(&root);
    let addr = ([127, 0, 0, 1], cfg.port).into();
    let server = Tftp::new(true);
    let mut events = server.subscribe();
    server.start(cfg).await.unwrap();
    event(&mut events, 2, "running").await;
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let request =
        b"\x00\x02firmware\0Octet\0BLKSIZE\x001024\0timeout\x001\0tsize\x008\0extra\0no\0";
    let (oack, tid) = exchange(&client, addr, request).await;
    assert_ne!(addr, tid);
    assert_eq!(oack, b"\x00\x06blksize\x008\0timeout\x001\0tsize\x008\0");
    let other = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let data = b"\x00\x03\x00\x0112345678";
    let (error, _) = exchange(&other, tid, data).await;
    assert_eq!(&error[..4], &[0, 5, 0, 5]);
    for _ in 0..2 {
        assert_eq!(exchange(&client, tid, data).await, (vec![0, 4, 0, 1], tid));
    }
    let path = root.path().join("firmware");
    assert!(!path.exists());
    for _ in 0..2 {
        assert_eq!(
            exchange(&client, tid, &[0, 3, 0, 2]).await,
            (vec![0, 4, 0, 2], tid)
        );
        assert_eq!(fs::read(&path).unwrap(), b"12345678");
    }
    let item = event(&mut events, 1, "completed").await;
    assert_eq!(item["data"]["type"], "write");
    assert_eq!(item["data"]["blocks"], 2);
    assert_eq!(item["data"]["bytes"], 8);
    assert_eq!(item["stats"]["transferCount"], 1);

    let request = b"\x00\x01firmware\0octet\0blksize\x008\0tsize\x000\0";
    let (oack, tid) = exchange(&client, addr, request).await;
    assert_eq!(oack, b"\x00\x06blksize\x008\0tsize\x008\0");
    assert_eq!(
        exchange(&client, tid, &[0, 4, 0, 0]).await,
        (data.to_vec(), tid)
    );
    assert_eq!(
        exchange(&client, tid, &[0, 4, 0, 1]).await,
        (vec![0, 3, 0, 2], tid)
    );
    client.send_to(&[0, 4, 0, 2], tid).await.unwrap();
    let item = event(&mut events, 1, "completed").await;
    assert_eq!(item["data"]["type"], "read");
    assert_eq!(item["data"]["totalSize"], 8);
    assert_eq!(item["stats"], server.snapshot().await["stats"]);
    assert_eq!(server.transfers().await[0], item["data"]);
    server.clear().await;
    assert_eq!(event(&mut events, 3, "").await["stats"]["transferCount"], 0);
    assert_eq!(server.transfers().await, json!([]));
    server.stop().await.unwrap();
    event(&mut events, 2, "stopped").await;
}

#[tokio::test]
async fn legacy_clients_use_512_without_options_on_each_available_family() {
    let root = tempfile::tempdir().unwrap();
    let cfg = config(&root);
    let server = Tftp::new(true);
    let mut events = server.subscribe();
    server.start(cfg.clone()).await.unwrap();
    let mut addresses = vec!["127.0.0.1:0"];
    if server.snapshot().await["ipv6"] == true {
        addresses.push("[::1]:0");
    }
    for address in addresses {
        let client = UdpSocket::bind(address).await.unwrap();
        let addr = SocketAddr::new(client.local_addr().unwrap().ip(), cfg.port);
        let (ack, tid) = exchange(&client, addr, b"\x00\x02file\0octet\0").await;
        assert_eq!(ack, [0, 4, 0, 0]);
        let data = b"\x00\x03\x00\x01more than eight bytes";
        assert_eq!(exchange(&client, tid, data).await.0, [0, 4, 0, 1]);
        event(&mut events, 1, "completed").await;
        let (received, tid) = exchange(&client, addr, b"\x00\x01file\0octet\0").await;
        assert_eq!(received, data);
        client.send_to(&[0, 4, 0, 1], tid).await.unwrap();
        let item = event(&mut events, 1, "completed").await;
        assert_eq!(item["data"]["blockSize"], 512);
        assert_eq!(
            item["data"]["ipVersion"],
            if addr.is_ipv4() { "IPv4" } else { "IPv6" }
        );
    }
    server.stop().await.unwrap();
}

#[tokio::test]
async fn errors_permissions_and_listener_lifecycle() {
    let root = tempfile::tempdir().unwrap();
    let mut cfg = config(&root);
    let server = Tftp::new(true);
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = ([127, 0, 0, 1], cfg.port).into();
    let occupied = UdpSocket::bind(addr).await.unwrap();
    assert!(server.start(cfg.clone()).await.is_err());
    assert_eq!(server.snapshot().await["running"], false);
    drop(occupied);
    server.start(cfg.clone()).await.unwrap();
    assert!(server.start(cfg.clone()).await.is_err());
    for (request, code) in [
        ("\x00\x01missing\0octet\0", 1),
        ("\x00\x01../file\0octet\0", 2),
        ("\x00\x02/absolute\0octet\0", 2),
        ("\x00\x02..\\file\0octet\0", 2),
        ("\x00\x01file\0octet", 4),
        ("\x00\x02file\0octet\0blksize\x007\0", 8),
        ("\x00\x02file\0octet\0timeout\x000\0", 8),
    ] {
        let (packet, _) = exchange(&client, addr, request.as_bytes()).await;
        assert_eq!(&packet[..4], &[0, 5, 0, code], "{request:?}");
    }

    fs::write(root.path().join("file"), b"original").unwrap();
    let (_, tid) = exchange(
        &client,
        addr,
        b"\x00\x02file\0octet\0blksize\x008\0timeout\x00255\0",
    )
    .await;
    let (packet, _) = exchange(&client, tid, b"\x00\x03\x00\x0112345678").await;
    assert_eq!(packet, [0, 4, 0, 1]);
    timeout(Duration::from_secs(2), server.stop())
        .await
        .unwrap()
        .unwrap();
    UdpSocket::bind(tid).await.unwrap();
    assert_eq!(fs::read(root.path().join("file")).unwrap(), b"original");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    assert_eq!(server.transfers().await, json!([]));
    cfg.allow_write = false;
    cfg.allow_read = false;
    server.start(cfg).await.unwrap();
    for opcode in [1, 2] {
        let mut request = *b"\x00\x00file\0octet\0";
        request[1] = opcode;
        let (packet, _) = exchange(&client, addr, &request).await;
        assert_eq!(&packet[..4], &[0, 5, 0, 2]);
    }
    server.stop().await.unwrap();
}

#[tokio::test]
async fn timeout_retransmits_and_discards_staged_upload() {
    let root = tempfile::tempdir().unwrap();
    let cfg = config(&root);
    let addr = ([127, 0, 0, 1], cfg.port).into();
    let server = Tftp::new(true);
    let mut events = server.subscribe();
    server.start(cfg).await.unwrap();
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let first = exchange(&client, addr, b"\x00\x02test\0octet\0").await;
    assert_eq!(first.0, [0, 4, 0, 0]);
    assert_eq!(receive(&client).await, first);
    assert_eq!(
        event(&mut events, 1, "error").await["data"]["message"],
        "传输超时"
    );
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    server.stop().await.unwrap();
}

#[tokio::test]
async fn maximum_negotiated_block_fits_in_one_datagram() {
    let root = tempfile::tempdir().unwrap();
    let mut cfg = config(&root);
    cfg.block_size = 65464;
    let addr = ([127, 0, 0, 1], cfg.port).into();
    let server = Tftp::new(true);
    let content = vec![0xab; cfg.block_size];
    fs::write(root.path().join("image"), &content).unwrap();
    server.start(cfg).await.unwrap();
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    socket2::SockRef::from(&client)
        .set_recv_buffer_size(65535)
        .unwrap();
    let (oack, tid) = exchange(&client, addr, b"\x00\x01image\0octet\0blksize\x0065464\0").await;
    assert_eq!(oack, b"\x00\x06blksize\x0065464\0");
    let (packet, _) = exchange(&client, tid, &[0, 4, 0, 0]).await;
    assert_eq!(&packet[..4], &[0, 3, 0, 1]);
    assert_eq!(&packet[4..], content);
    assert_eq!(exchange(&client, tid, &[0, 4, 0, 1]).await.0, [0, 3, 0, 2]);
    client.send_to(&[0, 4, 0, 2], tid).await.unwrap();
    server.stop().await.unwrap();
}

#[tokio::test]
async fn bounded_history_and_clear_during_upload() {
    let root = tempfile::tempdir().unwrap();
    let mut cfg = config(&root);
    cfg.allow_read = false;
    let addr = ([127, 0, 0, 1], cfg.port).into();
    let server = Tftp::new(true);
    server.start(cfg).await.unwrap();
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    for _ in 0..201 {
        let (packet, _) = exchange(&client, addr, b"\x00\x01blocked\0octet\0").await;
        assert_eq!(&packet[..4], &[0, 5, 0, 2]);
    }
    let list = server.transfers().await;
    assert_eq!(list.as_array().unwrap().len(), 200);
    assert_eq!(list[0]["id"], 201);
    assert_eq!(list[199]["id"], 2);
    let (_, tid) = exchange(&client, addr, b"\x00\x02test\0octet\0").await;
    server.clear().await;
    for _ in 0..2 {
        assert_eq!(exchange(&client, tid, &[0, 3, 0, 1]).await.0, [0, 4, 0, 1]);
    }
    assert_eq!(server.transfers().await, json!([]));
    assert_eq!(server.snapshot().await["stats"]["transferCount"], 0);
    server.stop().await.unwrap();
}
