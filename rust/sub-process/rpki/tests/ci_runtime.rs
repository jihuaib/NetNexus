use netnexus_rpki::{
    normalize, offline_keys,
    Operation::{self, *},
    Server,
};
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufWriter, Write},
    path::Path,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::broadcast::Receiver,
    time::{interval, timeout, Instant},
};

const HOST: &str = "127.0.0.1";
const WAIT: Duration = Duration::from_secs(8);
const RESET: [u8; 8] = [2, 2, 0, 0, 0, 0, 0, 8];

fn port() -> u16 {
    std::net::TcpListener::bind((HOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}
fn config(port: u16, max: u8) -> Value {
    json!({"config":{"port":port,"maxProtocolVersion":max},"auth":{"authType":"none"}})
}
async fn start(server: &Server, max: u8) -> u16 {
    let port = port();
    server.start(config(port, max)).await.unwrap();
    port
}
async fn run(server: &Server, op: Operation, args: Value) -> Value {
    server.perform(op, args).await.unwrap()
}
async fn frame(socket: &mut TcpStream) -> Vec<u8> {
    let mut bytes = vec![0; 8];
    socket.read_exact(&mut bytes).await.unwrap();
    let len = u32::from_be_bytes(bytes[4..8].try_into().unwrap()) as usize;
    assert!((8..=16 * 1024 * 1024).contains(&len));
    bytes.resize(len, 0);
    socket.read_exact(&mut bytes[8..]).await.unwrap();
    bytes
}
async fn client_event(events: &mut Receiver<Value>, kind: &str) {
    loop {
        let event = events.recv().await.unwrap();
        if event["type"] == "clients" {
            assert_eq!(event["data"]["opType"], kind);
            return;
        }
    }
}

#[tokio::test]
async fn rpki_version_downgrade_session_cleanup() {
    timeout(WAIT, async {
        let root = tempfile::tempdir().unwrap();
        let server = Server::new(root.path(), true);
        let mut events = server.subscribe();
        let port = start(&server, 0).await;
        let mut peer = TcpStream::connect((HOST, port)).await.unwrap();
        client_event(&mut events, "add").await;
        assert_eq!(
            run(&server, Clients, json!({}))
                .await
                .as_array()
                .unwrap()
                .len(),
            1
        );
        peer.write_all(&RESET).await.unwrap();
        assert_eq!(
            frame(&mut peer).await,
            hex::decode("000a0004000000100000000000000000").unwrap()
        );
        assert_eq!(peer.read(&mut [0; 1]).await.unwrap(), 0);
        client_event(&mut events, "delete").await;
        assert_eq!(run(&server, Clients, json!({})).await, json!([]));
        server.stop().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rpki_stop_sends_fin() {
    timeout(WAIT, async {
        let root = tempfile::tempdir().unwrap();
        let server = Server::new(root.path(), true);
        let mut events = server.subscribe();
        let port = start(&server, 2).await;
        let mut peer = TcpStream::connect((HOST, port)).await.unwrap();
        client_event(&mut events, "add").await;
        let finish = async {
            assert_eq!(peer.read(&mut [0; 8]).await.unwrap(), 0);
            peer.shutdown().await.unwrap();
        };
        tokio::join!(server.stop(), finish);
        client_event(&mut events, "delete").await;
        assert!(!server.snapshot().await["running"].as_bool().unwrap());
        assert!(server.perform(Clients, json!({})).await.is_err());
        assert!(TcpStream::connect((HOST, port)).await.is_err());
        server.start(config(port, 2)).await.unwrap();
        assert_eq!(run(&server, Clients, json!({})).await, json!([]));
        server.stop().await;
    })
    .await
    .unwrap();
}

async fn reset(peer: &mut TcpStream, version: u8) -> [u8; 2] {
    let mut reset = RESET;
    reset[0] = version;
    peer.write_all(&reset[..3]).await.unwrap();
    peer.write_all(&reset[3..]).await.unwrap();
    let response = frame(peer).await;
    assert_eq!(&response[..2], &[version, 3]);
    let end = frame(peer).await;
    assert_eq!(&end[..2], &[version, 7]);
    assert_eq!(&end[8..12], &1u32.to_be_bytes());
    response[2..4].try_into().unwrap()
}
async fn serial(
    peer: &mut TcpStream,
    version: u8,
    id: [u8; 2],
    from: u32,
    expected: &[u8],
) -> Vec<Vec<u8>> {
    let mut message = vec![version, 1, id[0], id[1], 0, 0, 0, 12];
    message.extend(from.to_be_bytes());
    peer.write_all(&message).await.unwrap();
    let mut replies = vec![];
    for kind in expected {
        let reply = frame(peer).await;
        assert_eq!(&reply[..2], &[version, *kind]);
        replies.push(reply);
    }
    replies
}
async fn notify(peer: &mut TcpStream, version: u8, serial: u32) {
    let bytes = frame(peer).await;
    assert_eq!(&bytes[..2], &[version, 0]);
    assert_eq!(&bytes[8..], &serial.to_be_bytes());
}
#[tokio::test]
async fn rpki_serial_history() {
    timeout(WAIT, async {
        let root = tempfile::tempdir().unwrap();
        let server = Server::new(root.path(), true);
        let port = start(&server, 2).await;
        let mut v1 = TcpStream::connect((HOST, port)).await.unwrap();
        let mut v2 = TcpStream::connect((HOST, port)).await.unwrap();
        let one = reset(&mut v1, 1).await;
        let two = reset(&mut v2, 2).await;
        let roa = json!({"prefix":"192.0.2.7/24","asn":"AS65001","maxLength":24});
        let aspa = json!({"customerAsn":65000,"providerAsns":[65002,65001,65001],"afiFlags":3});
        assert_eq!(run(&server, AddRoa, roa.clone()).await["cacheSerial"], 2);
        notify(&mut v1, 1, 2).await;
        notify(&mut v2, 2, 2).await;
        assert!(server
            .perform(AddRoa, roa.clone())
            .await
            .unwrap_err()
            .contains("已经存在"));
        let delta = serial(&mut v2, 2, two, 1, &[3, 4, 7]).await;
        assert_eq!(
            &delta[1][8..],
            &hex::decode("01181800c00002000000fde9").unwrap()
        );
        serial(&mut v2, 2, two, 2, &[3, 7]).await;
        assert_eq!(run(&server, AddAspa, aspa.clone()).await["cacheSerial"], 3);
        notify(&mut v1, 1, 3).await;
        notify(&mut v2, 2, 3).await;
        assert_eq!(run(&server, AddAspa, aspa).await["changed"], 0);
        serial(&mut v1, 1, one, 1, &[3, 4, 7]).await;
        let delta = serial(&mut v2, 2, two, 1, &[3, 4, 11, 7]).await;
        assert_eq!(
            &delta[2][8..],
            &hex::decode("0000fde80000fdea0000fde90000fde9").unwrap()
        );
        let change = run(
            &server,
            AddAspa,
            json!({"customerAsn":65000,"providerAsns":[65003],"afiFlags":1}),
        )
        .await;
        assert_eq!(
            change["previous"]["providerAsns"],
            json!([65002, 65001, 65001])
        );
        assert_eq!(change["cacheSerial"], 4);
        notify(&mut v2, 2, 4).await;
        let delta = serial(&mut v2, 2, two, 3, &[3, 11, 7]).await;
        assert_eq!(&delta[1][8..], &hex::decode("0000fde80000fdeb").unwrap());
        assert_eq!(
            run(&server, DeleteAllAspa, json!({})).await["cacheSerial"],
            5
        );
        notify(&mut v2, 2, 5).await;
        serial(&mut v2, 2, two, 4, &[8]).await;
        serial(&mut v2, 2, two, 5, &[3, 7]).await;
        let withdraw = run(&server, DeleteRoa, roa).await;
        assert_eq!(withdraw["cacheSerial"], 6);
        notify(&mut v2, 2, 6).await;
        let delta = serial(&mut v2, 2, two, 5, &[3, 4, 7]).await;
        assert_eq!(delta[1][8], 0);
        drop((v1, v2));
        server.stop().await;
    })
    .await
    .unwrap();
}

fn records(path: &Path, key: &str, n: u32, make: impl Fn(u32) -> Value) {
    let mut file = BufWriter::new(fs::File::create(path).unwrap());
    write!(file, "{{\"{key}\":[").unwrap();
    for i in 0..n {
        if i > 0 {
            file.write_all(b",").unwrap();
        }
        serde_json::to_writer(&mut file, &make(i)).unwrap();
    }
    file.write_all(b"]}").unwrap();
    file.flush().unwrap();
}

#[tokio::test]
async fn rpki_import_worker() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::new(dir.path(), true);
    start(&server, 2).await;
    let path = dir.path().join("feed.json");
    let untrusted = dir.path().join("untrusted.sqlite");
    let args = json!({"filePath":path,"dbPath":untrusted});
    let roa = |i: u32| json!({"prefix":format!("10.{}.{}.{}/32",i>>16,(i>>8)&255,i&255),"asn":format!("AS{}",64512+i),"maxLength":32});
    records(&path, "roas", 6001, roa);
    for (op, count) in [(ImportRoa, 6001), (ImportAspa, 3001)] {
        if op == ImportAspa {
            records(
                &path,
                "aspas",
                3001,
                |i| json!({"customerAsn":100000+i,"providerAsns":[700000+i,800000+i],"afiFlags":i%3+1}),
            );
        }
        let result = run(&server, op, args.clone()).await;
        assert_eq!(result["imported"], count);
        assert_eq!(result["changed"], count);
        assert_eq!(result["total"], count);
        assert!(result
            .as_object()
            .unwrap()
            .values()
            .all(|v| !v.is_array() && !v.is_object()));
    }
    for (op, broken) in [
        (
            ImportRoa,
            r#"{"roas":[{"prefix":"203.0.113.0/24","asn":65001},"#,
        ),
        (
            ImportAspa,
            r#"{"aspas":[{"customerAsn":100000,"providerAsns":[1]},"#,
        ),
    ] {
        fs::write(&path, broken).unwrap();
        assert!(server.perform(op, args.clone()).await.is_err());
    }
    assert_eq!(run(&server, Roas, json!({})).await["total"], 6001);
    let aspas = run(&server, Aspas, json!({})).await;
    assert_eq!(aspas["total"], 3001);
    assert_eq!(aspas["items"][0]["providerAsns"], json!([700000, 800000]));
    run(&server, DeleteAllRoa, json!({})).await;
    records(&path, "roas", 100000, roa);
    let mut timer = interval(Duration::from_millis(10));
    timer.tick().await;
    let mut previous = Instant::now();
    let mut beats = 0;
    let pending = server.perform(ImportRoa, args);
    tokio::pin!(pending);
    let stats = loop {
        tokio::select! {
            result=&mut pending=>break result.unwrap(),
            _=timer.tick()=>{
                assert!(previous.elapsed()<Duration::from_millis(250));
                previous=Instant::now();
                beats+=1;
            }
        }
    };
    assert!(beats >= 2);
    assert_eq!(stats["imported"], 100000);
    assert!(!untrusted.exists());
    server.stop().await;
}

#[tokio::test]
async fn rpki_sqlite_app() {
    let root = tempfile::tempdir().unwrap();
    let server = Server::new(root.path(), true);
    let port = port();
    let roa = json!({"prefix":"192.0.2.7/24","asn":"AS65000","maxLength":24});
    let aspa = json!({"customerAsn":65000,"providerAsns":[65020,65021],"afiFlags":3});
    let blocked = TcpListener::bind((HOST, port)).await.unwrap();
    assert!(server.start(config(port, 2)).await.is_err());
    assert_eq!(server.snapshot().await["running"], false);
    drop(blocked);
    for op in [
        AddRoa, AddAspa, DeleteRoa, DeleteAspa, Roas, Aspas, ImportRoa, ImportAspa, Clients,
    ] {
        assert!(server
            .perform(op, json!({}))
            .await
            .unwrap_err()
            .contains("未运行"));
    }
    let (a, b) = tokio::join!(server.start(config(port, 2)), server.start(config(port, 2)));
    assert_ne!(a.is_ok(), b.is_ok());
    assert_eq!(run(&server, AddRoa, roa).await["added"], 1);
    assert_eq!(run(&server, AddAspa, aspa).await["added"], 1);
    for op in [Roas, Aspas] {
        assert_eq!(
            run(&server, op, json!({"page":1,"pageSize":25})).await["storageTotal"],
            1
        );
    }
    let feed = root.path().join("feed.json");
    fs::write(&feed,r#"{"roas":[{"prefix":"198.51.100.0/24","asn":65001,"maxLength":24},{"prefix":"203.0.113.0/24","asn":65002,"maxLength":24}]}"#).unwrap();
    assert_eq!(
        run(&server, ImportRoa, json!({"filePath":feed})).await["imported"],
        2
    );
    fs::write(&feed,r#"{"aspas":[{"customer_asid":65001,"providers":[65010,65011]},{"customer_asid":65002,"providers":[65012]}]}"#).unwrap();
    assert_eq!(
        run(&server, ImportAspa, json!({"filePath":feed})).await["imported"],
        2
    );
    server.stop().await;
    assert!(server.perform(Roas, json!({})).await.is_err());
    let key =
        json!({"ski":"0123456789ABCDEF0123456789ABCDEF01234567","asn":"65001","spki":"aabbccdd"});
    offline_keys(root.path(), AddRouterKey, key.clone())
        .await
        .unwrap();
    assert!(offline_keys(root.path(), AddRouterKey, key.clone())
        .await
        .is_err());
    server.start(config(port, 2)).await.unwrap();
    for op in [Roas, Aspas] {
        assert_eq!(run(&server, op, json!({})).await["storageTotal"], 3);
    }
    assert_eq!(
        run(&server, RouterKeys, json!({}))
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    server.stop().await;
    offline_keys(root.path(), DeleteRouterKey, key)
        .await
        .unwrap();
}

#[tokio::test]
async fn rpki_tcp_auth_proxy() {
    let root = tempfile::tempdir().unwrap();
    let server = Server::new(root.path(), true);
    let port = port();
    for (mode, field) in [("tcp-ao", "tcpAoProfileId"), ("tcp-md5", "tcpMd5ProfileId")] {
        let settings =
            json!({"port":port,"authType":mode,field:"profile-1","key":"private-test-key"});
        let normalized = normalize(&settings).unwrap();
        assert_eq!(normalized[field], "profile-1");
        assert!(!normalized.to_string().contains("private-test-key"));
        let profile = if mode == "tcp-ao" {
            json!({"peer":"127.0.0.1/32","keys":[{"id":"k1","sndId":1,"rcvId":1,"key":"private-test-key","algorithm":"hmac(sha1)"}]})
        } else {
            json!({"peer":"127.0.0.1/32","key":"private-test-key"})
        };
        netnexus_tcp_auth::validate(&json!({"authType":mode,"profiles":[profile]})).unwrap();
        for auth in [
            json!({"authType":"none"}),
            json!({"authType":mode,"profiles":[]}),
            json!({"authType":mode,"profiles":[profile,profile]}),
            json!({"authType":mode,"profiles":[{"peer":"invalid","key":"private-test-key"}]}),
        ] {
            let err = server
                .start(json!({"config":settings,"auth":auth}))
                .await
                .unwrap_err();
            assert!(!err.contains("private-test-key"));
            assert_eq!(server.snapshot().await["running"], false);
            assert!(TcpStream::connect((HOST, port)).await.is_err());
        }
    }
    server.start(config(port, 2)).await.unwrap();
    assert!(server
        .perform(Reload, json!({"authType":"tcp-ao","profiles":[]}))
        .await
        .is_err());
    server.stop().await;
}
