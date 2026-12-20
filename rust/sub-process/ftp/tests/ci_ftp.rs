use netnexus_ftp::{event, Config, Ftp, User};
use std::{io::ErrorKind, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};

#[tokio::test]
async fn ftp_session_lifecycle() {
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
        let mut control = BufReader::new(TcpStream::connect(addr).await.unwrap());
        control
            .get_mut()
            .write_all(b"USER user\r\nPASS pass\r\nEPSV\r\n")
            .await
            .unwrap();
        let mut reply = String::new();
        for code in ["220", "331", "230", "229"] {
            reply.clear();
            control.read_line(&mut reply).await.unwrap();
            assert!(reply.starts_with(code), "{reply}");
        }
        let passive = (
            addr.ip(),
            reply.split('|').nth(3).unwrap().parse::<u16>().unwrap(),
        );
        let mut data = TcpStream::connect(passive).await.unwrap();
        control
            .get_mut()
            .write_all(b"STOR unfinished\r\n")
            .await
            .unwrap();
        reply.clear();
        control.read_line(&mut reply).await.unwrap();
        assert!(reply.starts_with("150"));
        assert_eq!(ftp.clients().await.as_array().unwrap().len(), 1);
        let mut events = ftp.subscribe();
        ftp.stop().await.unwrap();
        for stream in [control.get_mut(), &mut data] {
            match stream.read(&mut [0]).await {
                Ok(size) => assert_eq!(size, 0),
                Err(e) => assert_eq!(e.kind(), ErrorKind::ConnectionReset),
            }
        }
        assert!(TcpStream::connect(passive).await.is_err());
        assert!(ftp.clients().await.as_array().unwrap().is_empty());
        let removed = events.recv().await.unwrap();
        assert_eq!(removed["type"], event::CLIENT_EVENT);
        assert_eq!(removed["opType"], "remove");
        assert_eq!(events.recv().await.unwrap()["type"], event::SERVER_STATUS);
        assert!(events.is_empty());
        assert_eq!(root.path().read_dir().unwrap().count(), 0);
    })
    .await
    .unwrap();
}
