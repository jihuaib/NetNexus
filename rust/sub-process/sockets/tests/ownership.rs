use netnexus_socket_tools::{SocketTools, GENERATION_SPAN};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::{net::UdpSocket, sync::broadcast, time::timeout};

async fn next(events: &mut broadcast::Receiver<Value>) -> Value {
    timeout(Duration::from_secs(3), events.recv())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn worker_events_and_socket_ids_are_scoped_to_owner_and_generation() {
    let owner = u128::MAX;
    let host = Arc::new(SocketTools::new());
    let mut events = host.subscribe(owner);
    let mut other = host.subscribe(101);
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let options = json!({"host":"127.0.0.1","port":peer.local_addr().unwrap().port()});
    let mut stale = Value::Null;
    for generation in 1..=2 {
        let destination = host.clone();
        let worker =
            SocketTools::with_events(generation, move |id, event| destination.relay(id, event));
        let opened = worker
            .request(owner, "udpOpen", options.clone())
            .await
            .unwrap();
        assert!(opened["seq"].as_u64().unwrap() > (generation - 1) * GENERATION_SPAN);
        assert_eq!(next(&mut events).await["data"], opened);
        let ready = next(&mut events).await;
        assert_eq!(ready["data"]["state"], "listening");
        let port = ready["data"]["localPort"].as_u64().unwrap() as u16;
        let id = opened["id"].clone();
        assert_ne!(id, stale);
        if !stale.is_null() {
            let old = worker
                .request(owner, "udpClose", json!({"id":stale}))
                .await
                .unwrap();
            assert_eq!(old["closed"], false);
        }
        let forged = worker
            .request(101, "udpClose", json!({"id":id}))
            .await
            .unwrap();
        assert_eq!(forged["closed"], false);
        assert!(worker.snapshot(101)["udp"].is_null());
        assert!(worker.running());
        peer.send_to(b"private", ("127.0.0.1", port)).await.unwrap();
        let payload = next(&mut events).await;
        assert_eq!(payload["type"], "tools:udpData");
        assert_eq!(payload["data"]["dataText"], "private");
        assert_eq!(worker.snapshot(owner)["udp"]["bytesReceived"], 7);
        assert!(other.is_empty());
        worker.shutdown().await;
        assert_eq!(next(&mut events).await["data"]["state"], "closed");
        host.resync();
        assert_eq!(next(&mut events).await, json!({"type":"resync"}));
        assert_eq!(next(&mut other).await, json!({"type":"resync"}));
        stale = id;
    }
    host.shutdown().await;
}
