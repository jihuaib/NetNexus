//! Download requests from tftp_transfer.js that have no tsize option.
use netnexus_tftp::{Config, Tftp};
use std::{fs, net::SocketAddr, time::Duration};
use tokio::{net::UdpSocket, time::timeout};

const BLOCK: usize = 512;
const RRQ: u8 = 1;
const DATA: u8 = 3;
const ACK: u8 = 4;
const OACK: u8 = 6;

async fn download(server: SocketAddr, name: &str, data: &[u8], negotiate: bool) {
    let client = UdpSocket::bind((server.ip(), 0)).await.unwrap();
    let mut request = vec![0, RRQ];
    request.extend_from_slice(format!("{name}\0octet\0").as_bytes());
    if negotiate {
        request.extend_from_slice(b"blksize\x001024\0");
    }
    client.send_to(&request, server).await.unwrap();
    let mut packet = [0; 2048];
    let (mut size, tid) = client.recv_from(&mut packet).await.unwrap();
    assert_eq!(tid.ip(), server.ip());
    assert_ne!(tid.port(), server.port());
    client.connect(tid).await.unwrap();
    if negotiate {
        assert_eq!(&packet[..2], &[0, OACK]);
        assert_eq!(&packet[2..size], b"blksize\x00512\0");
        client.send(&[0, ACK, 0, 0]).await.unwrap();
        size = client.recv(&mut packet).await.unwrap();
    }
    let mut received = Vec::new();
    for i in 0..=data.len() / BLOCK {
        let block = (i + 1) as u8;
        assert_eq!(&packet[..4], &[0, DATA, 0, block]);
        let end = data.len().min((i + 1) * BLOCK);
        assert_eq!(&packet[4..size], &data[i * BLOCK..end]);
        received.extend_from_slice(&packet[4..size]);
        client.send(&[0, ACK, 0, block]).await.unwrap();
        if size < BLOCK + 4 {
            break;
        }
        size = client.recv(&mut packet).await.unwrap();
    }
    assert_eq!(received, data);
}

#[tokio::test]
async fn preexisting_exact_file_and_ipv6_blocksize_without_tsize() {
    timeout(Duration::from_secs(10), async {
        let temp = tempfile::tempdir().unwrap();
        let v4 = UdpSocket::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap();
        let bytes = (0..3000).map(|i| (i * 41 + 3) as u8).collect::<Vec<_>>();
        fs::write(temp.path().join("exact.bin"), &bytes[..1024]).unwrap();
        fs::write(temp.path().join("v6.bin"), &bytes).unwrap();
        let tftp = Tftp::new(true);
        tftp.start(Config {
            root_dir: temp.path().to_string_lossy().into_owned(),
            port: v4.port(),
            block_size: BLOCK,
            timeout: 2,
            retries: 3,
            ..Config::default()
        })
        .await
        .unwrap();
        download(v4, "exact.bin", &bytes[..1024], false).await;
        if UdpSocket::bind("[::1]:0").await.is_ok() {
            let v6 = SocketAddr::new(std::net::Ipv6Addr::LOCALHOST.into(), v4.port());
            download(v6, "v6.bin", &bytes, true).await;
        }
        tftp.stop().await.unwrap();
    })
    .await
    .unwrap();
}
