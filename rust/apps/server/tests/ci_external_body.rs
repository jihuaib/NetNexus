//! Regression for reuse of an external-access connection after an oversized POST.
mod ci;

use ci::{free_port, Server, HOST};
use reqwest::{header::CONNECTION, StatusCode};
use serde_json::{json, Value};

#[tokio::test]
async fn oversized_body_and_following_status() {
    let server = Server::launch().await;
    let port = free_port();
    server
        .config(
            "bmp",
            json!({"port":free_port(), "threadCount":1, "bmpV4TlvDraft":20, "authType":"none"}),
        )
        .await;
    server.bmp(true).await;
    server
        .config(
            "external-access",
            json!({"mode":"http","host":HOST,"port":port,"maxPageSize":50,"cliMaxSessions":2}),
        )
        .await;
    let api = format!("http://{HOST}:{port}/api/v1/bmp");
    for _ in 0..8 {
        let response = server
            .client
            .post(format!("{api}/sessions"))
            .json(&json!({"padding":"x".repeat(65536)}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(response.headers().get(CONNECTION).unwrap(), "close");
        assert_eq!(
            response.json::<Value>().await.unwrap()["code"],
            "REQUEST_TOO_LARGE"
        );
        let status = ci::check(server.client.get(format!("{api}/status")), 200).await;
        assert_eq!(status["running"], true);
    }
    server.shutdown().await;
}
