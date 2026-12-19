#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncWriteExt, sync::broadcast};

    #[tokio::test]
    async fn idle_disconnect_flushes_pending_line() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut writer = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        writer.write_all(b"<13>pending").await.unwrap();
        let (reader, peer) = listener.accept().await.unwrap();
        let sink = Sink {
            history: Default::default(),
            events: broadcast::channel(8).0,
            limit: 128,
        };
        timeout(
            Duration::from_secs(2),
            read_tcp(reader, peer, sink.clone(), Duration::from_millis(30)),
        )
        .await
        .unwrap();
        let history = sink.history.lock().await;
        assert_eq!(history.detail(1).unwrap()["message"], "pending");
    }
}
