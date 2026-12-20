//! A desktop message monitor can inspect and clear history only. Independent
//! grants must not confer operator privileges or start a protocol process.
use netnexus_api::Service;
use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};

#[tokio::test]
async fn monitor_grant_is_one_use_scoped_and_revocable() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::desktop(dir.path().to_owned()).await.unwrap();
    let url = url::Url::parse(&service.window_url("/monitor/grpc-message-log")).unwrap();
    let code = url::form_urlencoded::parse(url.fragment().unwrap().as_bytes())
        .find(|(key, _)| key == "bootstrap")
        .unwrap()
        .1;
    let root = format!("{}/api/v2", service.origin());
    let client = Client::builder().no_proxy().build().unwrap();
    let login = || {
        client
            .post(format!("{root}/session"))
            .json(&json!({"code":code}))
            .send()
    };
    let session = login().await.unwrap().json::<Value>().await.unwrap();
    let token = session["data"]["token"].as_str().unwrap();
    assert_eq!(login().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    for (method, path, status) in [
        (Method::GET, "grpc/runtime", StatusCode::OK),
        (Method::POST, "grpc/messages/list", StatusCode::OK),
        (Method::POST, "grpc/messages/clear", StatusCode::OK),
        (Method::GET, "grpc/client/config", StatusCode::FORBIDDEN),
        (Method::PUT, "grpc/runtime", StatusCode::FORBIDDEN),
        (Method::POST, "grpc/server/start", StatusCode::FORBIDDEN),
        (Method::POST, "grpc/proto/compile", StatusCode::FORBIDDEN),
        (Method::GET, "processes", StatusCode::FORBIDDEN),
        (Method::GET, "syslog/messages", StatusCode::FORBIDDEN),
    ] {
        let res = client
            .request(method, format!("{root}/{path}"))
            .bearer_auth(token)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), status, "{path}");
        let reply = res.json::<Value>().await.unwrap();
        if status == StatusCode::FORBIDDEN {
            assert_eq!(reply["status"], "error");
            assert!(reply["data"].is_null());
        } else if path == "grpc/runtime" {
            assert_eq!(reply["data"]["running"], false);
        } else if path == "grpc/messages/list" {
            assert_eq!(reply["data"]["list"], json!([]));
        }
    }
    let runtime = client
        .get(format!("{root}/grpc/runtime"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(runtime["data"]["running"], false);
    service.close_grpc_monitor();
    let res = client
        .get(format!("{root}/grpc/runtime"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    service.shutdown().await;
}
