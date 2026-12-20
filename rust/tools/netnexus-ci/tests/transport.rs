//! Preserve worker request/response and event behavior at the Rust HTTP/2
//! boundary. The process-level cases use a real server in apps/server/tests.
use axum::{
    http::{Method, StatusCode},
    routing::{get, post},
    Json, Router,
};
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    service::TowerToHyperService,
};
use netnexus_contracts::process::EVENTS;
use netnexus_transport::client::Client;
use serde_json::{json, Value};
use tokio::{
    task::JoinHandle,
    time::{timeout, Duration},
};

const LIMIT: Duration = Duration::from_secs(10);
const ECHO: &str = "/api/v2/test/echo";

async fn connection() -> (Client, JoinHandle<()>, JoinHandle<()>) {
    let (up, down) = tokio::io::duplex(8192);
    let app = Router::new()
        .route(ECHO, post(|body: Json<Value>| async move { body }))
        .route(
            "/api/v2/test/reject",
            get(|| async {
                (
                    StatusCode::CONFLICT,
                    Json(json!({"msg":"revision conflict"})),
                )
            }),
        )
        .route(
            "/api/v2/test/wait",
            get(|| async { std::future::pending::<String>().await }),
        )
        .route(
            EVENTS,
            get(|| async { "{\"seq\":1}\n{\"seq\":2}\n{\"seq\":" }),
        );
    let server = tokio::spawn(async move {
        let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
            .serve_connection(TokioIo::new(down), TowerToHyperService::new(app))
            .await;
    });
    let (client, driver) = Client::connect(up).await.unwrap();
    let task = tokio::spawn(async move {
        let _ = driver.await;
    });
    (client, server, task)
}
#[tokio::test]
async fn protocol_process_serialization() {
    let (client, server, driver) = connection().await;
    let data = json!({"__proto__":{"visible":false},"constructor":"value","length":100,
        "items":[false,true,0,-5,1.5,null,"","中文、\n","\\","\u{0000}",9007199254740991_i64],
        "packet":[0,1,255,16,128],"routes":(0..2500).map(|i|json!({"prefix":format!("10.{}.{}.0/24",i/256,i%256),"asPath":[65001,65002],"index":i})).collect::<Vec<_>>()});
    let out = timeout(LIMIT, client.clone().json(Method::POST, ECHO, data.clone()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out, data);
    assert!(client
        .clone()
        .json_with_limit(Method::POST, ECHO, json!({"a":1}), 6)
        .await
        .is_err());
    assert_eq!(
        client
            .json_with_limit(Method::POST, ECHO, json!({"a":1}), 7)
            .await
            .unwrap(),
        json!({"a":1})
    );
    server.abort();
    driver.await.unwrap();
}

#[tokio::test]
async fn protocol_process_transport() {
    timeout(LIMIT, async {
        let (client, server, driver) = connection().await;
        assert!(client
            .clone()
            .json(Method::GET, "/not-a-resource", Value::Null)
            .await
            .is_err());
        let err = client
            .clone()
            .json(Method::GET, "/api/v2/test/reject", Value::Null)
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "revision conflict");
        let mut events = client.clone().subscribe().await.unwrap();
        let pending = tokio::spawn(client.clone().json(
            Method::GET,
            "/api/v2/test/wait",
            Value::Null,
        ));
        let mut requests = Vec::new();
        for i in 0..24 {
            let client = client.clone();
            requests.push(tokio::spawn(async move {
                let data = json!({"id":i,"text":"x".repeat(4800+i)});
                assert_eq!(
                    client.json(Method::POST, ECHO, data.clone()).await.unwrap(),
                    data
                );
            }));
        }
        assert_eq!(events.receive().await.unwrap(), json!({"seq":1}));
        assert_eq!(events.receive().await.unwrap(), json!({"seq":2}));
        assert!(events.receive().await.is_err());
        for job in requests {
            job.await.unwrap();
        }
        assert!(!pending.is_finished());
        server.abort();
        assert!(pending.await.unwrap().is_err());
        driver.await.unwrap();
        assert!(client.is_closed());
        assert!(client.json(Method::POST, ECHO, json!({})).await.is_err());
    })
    .await
    .expect("requests should settle when the inherited transport closes");
}
