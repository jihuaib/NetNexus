//! FTP passive mode belongs to one control session, even before any data
//! connection has arrived. Exercise session close without stopping the server.
use netnexus_ftp::{event, Config, Ftp, User};
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};

async fn reply(reader: &mut BufReader<TcpStream>, code: &str) -> String {
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert!(line.starts_with(code), "{line}");
    line
}

#[tokio::test]
async fn passive_listener_dies_with_its_control_session() {
    timeout(Duration::from_secs(5), async {
        let root = tempfile::tempdir().unwrap();
        let addr = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap();
        let ftp = Ftp::new(true);
        ftp.start(
            Config { port: addr.port() },
            User {
                username: "user".into(),
                password: "pass".into(),
                root_dir: root.path().to_string_lossy().into_owned(),
            },
        )
        .await
        .unwrap();
        for quit in [true, false] {
            let mut control = BufReader::new(TcpStream::connect(addr).await.unwrap());
            let client = control.get_ref().local_addr().unwrap();
            control
                .get_mut()
                .write_all(b"USER user\r\nPASS pass\r\nSTOR unconfigured\r\nEPSV\r\n")
                .await
                .unwrap();
            // The next session must never inherit the previous passive endpoint.
            for code in ["220", "331", "230", "425"] {
                reply(&mut control, code).await;
            }
            let passive = reply(&mut control, "229").await;
            let endpoint = (
                addr.ip(),
                passive.split('|').nth(3).unwrap().parse::<u16>().unwrap(),
            );
            assert!(TcpListener::bind(endpoint).await.is_err());
            assert_eq!(ftp.clients().await.as_array().unwrap().len(), 1);
            let mut events = ftp.subscribe();
            if quit {
                control.get_mut().write_all(b"QUIT\r\n").await.unwrap();
                reply(&mut control, "221").await;
            } else {
                control.get_mut().shutdown().await.unwrap();
            }
            assert_eq!(control.read(&mut [0]).await.unwrap(), 0);
            let removed = events.recv().await.unwrap();
            assert_eq!(removed["type"], event::CLIENT_EVENT);
            assert_eq!(removed["opType"], "remove");
            assert_eq!(removed["data"]["remotePort"], client.port());
            assert_eq!(removed["data"]["localPort"], addr.port());
            assert!(ftp.clients().await.as_array().unwrap().is_empty());
            assert_eq!(ftp.snapshot().await["running"], true);
            assert!(TcpStream::connect(endpoint).await.is_err());
            let released = TcpListener::bind(endpoint).await.unwrap();
            assert_eq!(released.local_addr().unwrap().port(), endpoint.1);
            assert!(events.is_empty());
        }
        ftp.stop().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn control_disconnect_after_queued_command_cancels_upload() {
    timeout(Duration::from_secs(5), async {
        let root = tempfile::tempdir().unwrap();
        let addr = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap();
        let ftp = Ftp::new(true);
        ftp.start(
            Config { port: addr.port() },
            User {
                username: "user".into(),
                password: "pass".into(),
                root_dir: root.path().to_string_lossy().into_owned(),
            },
        )
        .await
        .unwrap();
        for disconnect in [false, true] {
            let mut control = BufReader::new(TcpStream::connect(addr).await.unwrap());
            control
                .get_mut()
                .write_all(b"USER user\r\nPASS pass\r\nEPSV\r\n")
                .await
                .unwrap();
            for code in ["220", "331", "230"] {
                reply(&mut control, code).await;
            }
            let passive = reply(&mut control, "229").await;
            let endpoint = (
                addr.ip(),
                passive.split('|').nth(3).unwrap().parse::<u16>().unwrap(),
            );
            let mut data = TcpStream::connect(endpoint).await.unwrap();
            control
                .get_mut()
                .write_all(b"STOR queued\r\n")
                .await
                .unwrap();
            reply(&mut control, "150").await;
            let mut events = ftp.subscribe();
            control.get_mut().write_all(b"NOOP\r\n").await.unwrap();
            if disconnect {
                control.get_mut().shutdown().await.unwrap();
            } else {
                data.shutdown().await.unwrap();
                reply(&mut control, "226").await;
                reply(&mut control, "200").await;
                control.get_mut().write_all(b"QUIT\r\n").await.unwrap();
                reply(&mut control, "221").await;
            }
            assert_eq!(events.recv().await.unwrap()["opType"], "remove");
            assert_eq!(data.read(&mut [0]).await.unwrap(), 0);
            assert!(ftp.clients().await.as_array().unwrap().is_empty());
        }
        ftp.stop().await.unwrap();
    })
    .await
    .unwrap();
}
