use netnexus_dhcp::{Dhcp, SERVER_STATUS};
use serde_json::json;
use std::time::Duration;
use tokio::{net::UdpSocket, time::timeout};

const MAC: &str = "00:11:22:33:44:55";
const DUID: &str = "00010001aabbccdd";

async fn lease_v4(port: u16) {
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    peer.connect(("127.0.0.1", port)).await.unwrap();
    let mut request = vec![0; 236];
    request[..8].copy_from_slice(&[1, 1, 6, 0, 1, 2, 3, 4]);
    request[28..34].copy_from_slice(&[0, 17, 34, 51, 68, 85]);
    request.extend([99, 130, 83, 99, 53, 1, 3, 50, 4, 192, 168, 1, 100, 255]);
    peer.send(&request).await.unwrap();
    let mut response = [0; 1024];
    let size = peer.recv(&mut response).await.unwrap();
    assert_eq!(&response[16..20], &[192, 168, 1, 100]);
    assert!(response[240..size]
        .windows(3)
        .any(|option| option == [53, 1, 5]));
}

async fn lease_v6(port: u16) {
    let peer = UdpSocket::bind("[::1]:0").await.unwrap();
    peer.connect(("::1", port)).await.unwrap();
    // REQUEST with Client ID and one IA_NA.
    let mut request = vec![3, 1, 2, 3, 0, 1, 0, 8];
    request.extend(hex::decode(DUID).unwrap());
    request.extend([0, 3, 0, 12, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0, 0]);
    peer.send(&request).await.unwrap();
    let mut response = [0; 1024];
    let size = peer.recv(&mut response).await.unwrap();
    assert!(size > 4);
    assert_eq!(&response[..4], &[7, 1, 2, 3]);
}

#[tokio::test]
async fn dhcp_combined_process() {
    timeout(Duration::from_secs(6), async {
        let server = Dhcp::new(true);
        let mut events = server.subscribe();
        let v4 = UdpSocket::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let v6 = UdpSocket::bind("[::1]:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let config = json!({"serverPort":v4,"v6":{"serverPort":v6}});
        server.start(config.clone()).await.unwrap();
        let status = events.recv().await.unwrap();
        assert_eq!(status["type"], SERVER_STATUS);
        assert_eq!(status["data"]["v6Running"], true);
        assert_eq!(status["data"]["running"], true);
        assert!(server.start(config.clone()).await.is_err());
        lease_v4(v4).await;
        lease_v6(v6).await;
        let leases = server.leases().await;
        assert_eq!(leases.as_array().unwrap().len(), 2);
        for (index, version, id) in [(0, 4, MAC), (1, 6, DUID)] {
            let event = events.recv().await.unwrap();
            assert_eq!(event["version"], version);
            assert_eq!(event["opType"], "add");
            assert_eq!(leases[index]["id"], id);
            assert_eq!(leases[index]["version"], version);
        }
        for (version, id) in [(4, MAC), (6, DUID)] {
            server.release(version == 6, id.to_owned()).await.unwrap();
            let event = events.recv().await.unwrap();
            assert_eq!(event["version"], version);
            assert_eq!(event["opType"], "remove");
        }
        assert_eq!(server.leases().await, json!([]));
        server.stop().await.unwrap();
        assert_eq!(events.recv().await.unwrap()["data"]["status"], "stopped");
        assert!(server.stop().await.is_err());

        let occupied = UdpSocket::bind(("::1", v6)).await.unwrap();
        server.start(config).await.unwrap();
        let status = server.snapshot().await;
        assert_eq!(status["running"], true);
        assert_eq!(status["v6Running"], false);
        assert!(status["v6Error"].is_string());
        assert!(server.release(true, "missing-duid".into()).await.is_err());
        lease_v4(v4).await;
        assert_eq!(server.leases().await[0]["id"], MAC);
        server.stop().await.unwrap();
        drop(occupied);
        assert!(UdpSocket::bind(("127.0.0.1", v4)).await.is_ok());
        assert!(UdpSocket::bind(("::1", v6)).await.is_ok());
    })
    .await
    .unwrap();
}
