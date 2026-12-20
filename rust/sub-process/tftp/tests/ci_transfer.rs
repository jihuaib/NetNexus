use netnexus_tftp::{Config, Tftp};
use std::{fs, net::SocketAddr, time::Duration};
use tokio::{net::UdpSocket, time::timeout};

const RRQ: u8 = 1;
const WRQ: u8 = 2;
const DATA: u8 = 3;
const ACK: u8 = 4;
const ERROR: u8 = 5;
const OACK: u8 = 6;
const BLOCK: usize = 512;

async fn receive(socket: &UdpSocket) -> (Vec<u8>, SocketAddr) {
    let mut packet = vec![0; 2048];
    let (n, addr) = socket.recv_from(&mut packet).await.unwrap();
    packet.truncate(n);
    (packet, addr)
}

async fn request(
    server: SocketAddr,
    kind: u8,
    name: &str,
    size: Option<usize>,
) -> (UdpSocket, Vec<u8>) {
    let socket = UdpSocket::bind((server.ip(), 0)).await.unwrap();
    let mut packet = vec![0, kind];
    packet.extend_from_slice(format!("{name}\0octet\0").as_bytes());
    if let Some(bytes) = size {
        packet.extend_from_slice(format!("blksize\x001024\0tsize\0{bytes}\0").as_bytes());
    }
    socket.send_to(&packet, server).await.unwrap();
    let (first, peer) = receive(&socket).await;
    assert_eq!(server.ip(), peer.ip());
    socket.connect(peer).await.unwrap();
    (socket, first)
}

fn frame(op: u8, block: usize) -> Vec<u8> {
    let mut result = vec![0, op];
    result.extend_from_slice(&(block as u16).to_be_bytes());
    result
}

async fn transfer(
    server: SocketAddr,
    root: &std::path::Path,
    name: &str,
    bytes: &[u8],
    options: bool,
) {
    let path = root.join(name);
    let expected_oack = format!("\x00\x06blksize\x00512\0tsize\0{}\0", bytes.len());
    let (up, start) = request(server, WRQ, name, options.then_some(bytes.len())).await;
    if options {
        assert_eq!(start[1], OACK);
        assert_eq!(start, expected_oack.as_bytes());
    } else {
        assert_eq!(start, frame(ACK, 0));
    }
    for index in 0..=bytes.len() / BLOCK {
        let mut payload = frame(DATA, index + 1);
        payload.extend_from_slice(&bytes[index * BLOCK..bytes.len().min((index + 1) * BLOCK)]);
        up.send(&payload).await.unwrap();
        assert_eq!(receive(&up).await.0, frame(ACK, index + 1));
    }
    assert_eq!(fs::read(path).unwrap(), bytes);
    let (down, mut packet) = request(server, RRQ, name, options.then_some(0)).await;
    if options {
        assert_eq!(packet, expected_oack.as_bytes());
        down.send(&frame(ACK, 0)).await.unwrap();
        packet = receive(&down).await.0;
    }
    let mut content = Vec::new();
    for block in 1..=bytes.len() / BLOCK + 1 {
        assert_eq!(&packet[..4], frame(DATA, block));
        content.extend_from_slice(&packet[4..]);
        down.send(&frame(ACK, block)).await.unwrap();
        if block <= bytes.len() / BLOCK {
            assert_eq!(packet.len(), BLOCK + 4);
            packet = receive(&down).await.0;
        } else {
            assert_eq!(packet.len(), 4 + bytes.len() % BLOCK);
        }
    }
    assert_eq!(content, bytes);
}

#[tokio::test]
async fn tftp_transfer() {
    timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let port = std::net::UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut config = Config {
            root_dir: root.path().to_str().unwrap().to_string(),
            port,
            block_size: BLOCK,
            timeout: 2,
            retries: 3,
            ..Config::default()
        };
        let server = Tftp::new(true);
        server.start(config.clone()).await.unwrap();
        let v4 = SocketAddr::from(([127, 0, 0, 1], port));
        let bytes = (0..5000).map(|n| (n * 61 + 7) as u8).collect::<Vec<_>>();
        transfer(
            v4,
            root.path(),
            "small.txt",
            "Hello TFTP! 你好，TFTP！\n".as_bytes(),
            false,
        )
        .await;
        transfer(v4, root.path(), "big.bin", &bytes, true).await;
        transfer(v4, root.path(), "exact.bin", &bytes[..1024], false).await;
        for (file, code) in [("no-such-file.txt", 1), ("../../../../etc/passwd", 2)] {
            assert_eq!(
                &request(v4, RRQ, file, None).await.1[..4],
                &[0, ERROR, 0, code]
            );
        }
        if UdpSocket::bind("[::1]:0").await.is_ok() {
            assert_eq!(server.snapshot().await["ipv6"], true);
            transfer(
                SocketAddr::new(std::net::Ipv6Addr::LOCALHOST.into(), port),
                root.path(),
                "v6.bin",
                &bytes[..3000],
                true,
            )
            .await;
        }
        server.stop().await.unwrap();
        config.allow_write = false;
        server.start(config).await.unwrap();
        assert_eq!(
            &request(v4, WRQ, "blocked.txt", None).await.1[..4],
            &[0, ERROR, 0, 2]
        );
        assert!(!root.path().join("blocked.txt").exists());
        server.stop().await.unwrap();
    })
    .await
    .unwrap();
}
