use netnexus_ftp::{Config, Ftp, User};
use serde_json::json;
use std::{fs, net::SocketAddr, time::Duration};
use tempfile::{tempdir, TempDir};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const WAIT: Duration = Duration::from_secs(5);

struct Fixture {
    ftp: Ftp,
    root: TempDir,
    port: u16,
}

impl Fixture {
    async fn start() -> Self {
        let port = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let fixture = Self {
            ftp: Ftp::new(true),
            root: tempdir().unwrap(),
            port,
        };
        fixture
            .ftp
            .start(Config { port }, fixture.user())
            .await
            .unwrap();
        fixture
    }

    fn user(&self) -> User {
        User {
            username: "test".into(),
            password: "secret value".into(),
            root_dir: self.root.path().to_str().unwrap().into(),
        }
    }

    async fn client(&self, host: &str) -> Client {
        let stream = TcpStream::connect((host, self.port)).await.unwrap();
        let mut client = Client(BufReader::new(stream));
        client.receive("220").await;
        client
    }
}

struct Client(BufReader<TcpStream>);

impl Client {
    async fn send(&mut self, command: &str, code: &str) -> String {
        self.0
            .get_mut()
            .write_all(format!("{command}\r\n").as_bytes())
            .await
            .unwrap();
        self.receive(code).await
    }

    async fn receive(&mut self, code: &str) -> String {
        let mut line = String::new();
        timeout(WAIT, self.0.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        assert!(line.starts_with(code), "expected {code}, got {line:?}");
        line
    }

    async fn login(&mut self) {
        self.send("USER test", "331").await;
        self.send("PASS secret value", "230").await;
    }

    async fn epsv(&mut self) -> SocketAddr {
        let response = self.send("EPSV", "229").await;
        let mut address = self.0.get_ref().peer_addr().unwrap();
        address.set_port(response.split('|').nth(3).unwrap().parse().unwrap());
        address
    }
}

#[tokio::test]
async fn authentication_snapshots_and_disconnect_events() {
    let fixture = Fixture::start().await;
    let mut events = fixture.ftp.subscribe();
    let mut client = fixture.client("127.0.0.1").await;
    assert_eq!(events.recv().await.unwrap()["opType"], "add");
    client.send("PWD", "530").await;
    client.send("PASS secret value", "530").await;
    client.send("USER test", "331").await;
    client.send("PASS bad", "530").await;
    client.send("PASV", "530").await;
    client.login().await;
    let clients = fixture.ftp.clients().await;
    assert_eq!(clients[0]["authenticated"], true);
    assert_eq!(clients[0]["username"], "test");
    assert!(!clients.to_string().contains("secret value"));
    assert!(!fixture
        .ftp
        .snapshot()
        .await
        .to_string()
        .contains("secret value"));
    client.send("USER other", "530").await;
    client.send("PWD", "530").await;
    client.send("QUIT", "221").await;
    fixture.ftp.stop().await.unwrap();
    assert_eq!(fixture.ftp.clients().await, json!([]));
    let mut removed = 0;
    while let Ok(event) = events.try_recv() {
        assert!(!event.to_string().contains("secret value"));
        removed += usize::from(event["opType"] == "remove");
    }
    assert_eq!(removed, 1);
}

#[tokio::test]
async fn passive_upload_active_download_and_virtual_paths() {
    let fixture = Fixture::start().await;
    let mut client = fixture.client("127.0.0.1").await;
    client.login().await;
    client.send("CWD ../outside", "550").await;
    client.send("MKD 目录", "257").await;
    client.send("CWD 目录", "250").await;
    client.send("PWD", "257 \"/目录\"").await;
    client.send("TYPE I", "200").await;
    let passive = client.send("PASV", "227").await;
    let fields: Vec<u8> = passive
        .split_once('(')
        .unwrap()
        .1
        .split(')')
        .next()
        .unwrap()
        .split(',')
        .map(|n| n.parse().unwrap())
        .collect();
    assert_eq!(&fields[..4], [127, 0, 0, 1]);
    let port = u16::from_be_bytes([fields[4], fields[5]]);
    let mut data = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    client.send("STOR hello world", "150").await;
    let content = [0, 1, 255, b'\r', b'\n'].repeat(20_000);
    data.write_all(&content).await.unwrap();
    data.shutdown().await.unwrap();
    client.receive("226").await;
    client.send("SIZE hello world", "213 100000").await;
    client.send("RETR hello world", "425").await;
    client.send("PORT 127,0,0,2,9,1", "501").await;
    client.send("EPRT |1|127.0.0.1|22|", "501").await;
    let active = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let [hi, lo] = active.local_addr().unwrap().port().to_be_bytes();
    client
        .send(&format!("PORT 127,0,0,1,{hi},{lo}"), "200")
        .await;
    client.send("RETR hello world", "150").await;
    let (mut data, _) = timeout(WAIT, active.accept()).await.unwrap().unwrap();
    let mut received = vec![];
    timeout(WAIT, data.read_to_end(&mut received))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(received, content);
    client.receive("226").await;
    let mut data = TcpStream::connect(client.epsv().await).await.unwrap();
    client.send("LIST", "150").await;
    let mut listing = String::new();
    timeout(WAIT, data.read_to_string(&mut listing))
        .await
        .unwrap()
        .unwrap();
    assert!(listing.ends_with(" hello world\r\n"));
    client.receive("226").await;
    client.send("DELE hello world", "250").await;
    client.send("CDUP", "250").await;
    client.send("RMD 目录", "250").await;
    fixture.ftp.stop().await.unwrap();
}

#[tokio::test]
async fn stop_aborts_pending_upload_and_releases_listeners() {
    let fixture = Fixture::start().await;
    let config = Config { port: fixture.port };
    let other = Ftp::new(true);
    assert!(other.start(config.clone(), fixture.user()).await.is_err());
    let target = fixture.root.path().join("previous");
    fs::write(&target, b"previous").unwrap();
    let mut client = fixture.client("127.0.0.1").await;
    client.login().await;
    let pending = client.epsv().await;
    client.send("STOR previous", "150").await;
    timeout(WAIT, fixture.ftp.stop()).await.unwrap().unwrap();
    assert_eq!(fs::read(target).unwrap(), b"previous");
    assert_eq!(fs::read_dir(fixture.root.path()).unwrap().count(), 1);
    assert_eq!(
        timeout(WAIT, client.0.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    assert!(TcpStream::connect(pending).await.is_err());
    other.start(config, fixture.user()).await.unwrap();
    other.stop().await.unwrap();
}

#[tokio::test]
async fn extended_passive_and_framed_commands() {
    let fixture = Fixture::start().await;
    let mut hosts = vec!["127.0.0.1"];
    if fixture.ftp.snapshot().await["ipv6"] == true {
        hosts.push("::1");
    }
    for host in hosts {
        let mut client = fixture.client(host).await;
        client.0.get_mut().write_all(b"US").await.unwrap();
        client
            .send("ER test\r\nPASS secret value\r\nPWD", "331")
            .await;
        client.receive("230").await;
        client.receive("257").await;
        let endpoint = client.epsv().await;
        assert_eq!(endpoint.ip().to_string(), host);
        let mut data = TcpStream::connect(endpoint).await.unwrap();
        client.send("NLST", "150").await;
        assert_eq!(
            timeout(WAIT, data.read(&mut [0])).await.unwrap().unwrap(),
            0
        );
        client.receive("226").await;
        client.0.get_mut().write_all(&[b'a'; 8192]).await.unwrap();
        client.receive("500").await;
    }
    fixture.ftp.stop().await.unwrap();
}

#[tokio::test]
async fn losing_control_channel_cancels_open_data_connection() {
    let fixture = Fixture::start().await;
    let mut client = fixture.client("127.0.0.1").await;
    client.login().await;
    let mut data = TcpStream::connect(client.epsv().await).await.unwrap();
    client.send("STOR unfinished", "150").await;
    let mut events = fixture.ftp.subscribe();
    drop(client);
    let event = timeout(WAIT, events.recv()).await.unwrap().unwrap();
    assert_eq!(event["opType"], "remove");
    match timeout(WAIT, data.read(&mut [0])).await.unwrap() {
        Ok(count) => assert_eq!(count, 0),
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset),
    }
    assert_eq!(fs::read_dir(fixture.root.path()).unwrap().count(), 0);
    fixture.ftp.stop().await.unwrap();
}
