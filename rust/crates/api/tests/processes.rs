use netnexus_api::Service;
use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use tokio_tungstenite::{connect_async, tungstenite::client::IntoClientRequest};

async fn login(service: &Service, client: &Client, route: &str) -> String {
    let url = url::Url::parse(&service.window_url(route)).unwrap();
    let (_, code) = url::form_urlencoded::parse(url.fragment().unwrap().as_bytes())
        .find(|(key, _)| key == "bootstrap")
        .unwrap();
    let response = client
        .post(format!("{}/api/v2/session", service.origin()))
        .json(&json!({ "code": code }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    response["data"]["token"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn process_window_is_read_only_and_revoked_on_close() {
    let directory = tempfile::tempdir().unwrap();
    let service = Service::desktop(directory.path().to_owned()).await.unwrap();
    let client = Client::builder().no_proxy().build().unwrap();
    let root = format!("{}/api/v2", service.origin());
    let monitor = login(&service, &client, "/monitor/process-resource-manager").await;
    let operator = login(&service, &client, "/").await;
    let other = login(&service, &client, "/monitor/process-resource-manager?extra").await;
    for (method, path, expected) in [
        (Method::GET, "status", StatusCode::OK),
        (Method::GET, "preferences", StatusCode::OK),
        (Method::GET, "processes", StatusCode::OK),
        (Method::PUT, "preferences", StatusCode::FORBIDDEN),
        (Method::GET, "syslog/runtime", StatusCode::FORBIDDEN),
        (Method::GET, "ftp/users", StatusCode::FORBIDDEN),
        (Method::DELETE, "syslog/messages", StatusCode::FORBIDDEN),
    ] {
        let res = client
            .request(method, format!("{root}/{path}"))
            .bearer_auth(&monitor)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), expected, "{path}");
        if path == "processes" {
            let body = res.json::<Value>().await.unwrap();
            assert_eq!(body["data"]["app"]["pid"], std::process::id());
            assert_eq!(body["data"]["runtime"]["kind"], "desktop");
        }
    }
    let mut request = format!("{root}/events?scope=monitor")
        .replacen("http", "ws", 1)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("Origin", service.origin().parse().unwrap());
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("netnexus.v2, auth.{monitor}").parse().unwrap(),
    );
    let Err(tokio_tungstenite::tungstenite::Error::Http(res)) = connect_async(request).await else {
        panic!("process window must not subscribe");
    };
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    service.close_process_monitor();
    for (token, expected) in [
        (monitor, StatusCode::UNAUTHORIZED),
        (operator, StatusCode::OK),
        (other, StatusCode::FORBIDDEN),
    ] {
        let result = client
            .get(format!("{root}/processes"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(result.status(), expected);
    }
    service.shutdown().await;
}
