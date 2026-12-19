use super::*;
use reqwest::{Client, StatusCode};
use serde_json::json;
use std::fs;
use tokio_tungstenite::{connect_async, tungstenite::client::IntoClientRequest};

// A system proxy must never receive a loopback bootstrap or session token.
fn local_client() -> Client {
    Client::builder().no_proxy().build().unwrap()
}

fn launch_code(service: &Service, route: &str) -> String {
    let url = url::Url::parse(&service.window_url(route)).unwrap();
    assert!(url.query().is_none());
    let params = url::form_urlencoded::parse(url.fragment().unwrap().as_bytes());
    params
        .into_owned()
        .find(|(k, _)| k == "bootstrap")
        .unwrap()
        .1
}

async fn login(client: &Client, service: &Service, code: &str) -> String {
    let data = client
        .post(format!("{}/api/v2/session", service.origin()))
        .json(&json!({"code":code}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    data["data"]["token"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn desktop_window_credential_is_one_use_and_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let app = Service::desktop(dir.path().to_owned()).await.unwrap();
    assert!(!dir.path().join("access-token").exists());
    let client = local_client();
    let root = format!("{}/api/v2", app.origin());
    let code = launch_code(&app, "/");
    let operator = login(&client, &app, &code).await;
    let replay = client
        .post(format!("{root}/session"))
        .json(&json!({"code":code}))
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::UNAUTHORIZED);
    let monitor = login(
        &client,
        &app,
        &launch_code(&app, "/monitor/syslog-message-log"),
    )
    .await;
    for path in ["status", "preferences", "syslog/runtime", "syslog/messages"] {
        assert!(
            client
                .get(format!("{root}/{path}"))
                .bearer_auth(&monitor)
                .send()
                .await
                .unwrap()
                .status()
                .is_success(),
            "{path}"
        );
    }
    let denied = client
        .put(format!("{root}/syslog/runtime"))
        .bearer_auth(&monitor)
        .json(&json!({"running":true,"revision":0}))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let _replacement = login(
        &client,
        &app,
        &launch_code(&app, "/monitor/syslog-message-log"),
    )
    .await;
    for (token, expected) in [(monitor, 401), (operator, 200)] {
        assert_eq!(
            client
                .get(format!("{root}/status"))
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            expected
        );
    }
    assert!(!app.running().await);
    app.shutdown().await;
}

#[tokio::test]
async fn api_rejects_wrong_host_origin_and_unauthenticated_subscriptions() {
    let dir = tempfile::tempdir().unwrap();
    let app = Service::desktop(dir.path().to_owned()).await.unwrap();
    let client = local_client();
    let root = format!("{}/api/v2", app.origin());
    let token = login(&client, &app, &launch_code(&app, "/")).await;
    for (name, value) in [
        ("Host", "other.example"),
        ("Origin", "http://other.example"),
    ] {
        let r = client
            .get(format!("{root}/status"))
            .bearer_auth(&token)
            .header(name, value)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(
        client
            .get(format!("{root}/status"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let url = format!("{root}/events").replacen("http", "ws", 1);
    for (origin, auth, expected) in [
        ("http://other.example", &token[..], 403),
        (app.origin().as_str(), "bogus", 401),
    ] {
        let mut req = url.clone().into_client_request().unwrap();
        req.headers_mut().insert("Origin", origin.parse().unwrap());
        req.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            format!("netnexus.v2, auth.{auth}").parse().unwrap(),
        );
        let Err(tokio_tungstenite::tungstenite::Error::Http(res)) = connect_async(req).await else {
            panic!("unexpected handshake response")
        };
        assert_eq!(res.status().as_u16(), expected);
    }
    app.shutdown().await;
}

#[tokio::test]
async fn server_restarts_with_saved_preferences_and_config_but_no_old_session() {
    let dir = tempfile::tempdir().unwrap();
    let address = "127.0.0.1:0".parse().unwrap();
    let launch = || Service::server(dir.path().to_owned(), address, true);
    assert!(
        Service::server(dir.path().to_owned(), "0.0.0.0:0".parse().unwrap(), true)
            .await
            .is_err()
    );
    let app = launch().await.unwrap();
    assert!(launch().await.is_err());
    let code = fs::read_to_string(dir.path().join("access-token")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(dir.path().join("access-token"))
                .unwrap()
                .permissions()
                .mode()
                & 0o077,
            0
        );
    }
    let client = local_client();
    let token = login(&client, &app, &code).await;
    let theme = client
        .put(format!("{}/api/v2/preferences", app.origin()))
        .bearer_auth(&token)
        .json(&json!({"theme":"dark"}))
        .send()
        .await
        .unwrap();
    assert_eq!(theme.status(), StatusCode::OK);
    app.set_syslog_config(json!({"port":5514}), 0)
        .await
        .unwrap();
    assert!(app
        .set_syslog_config(json!({"port":6514}), 0)
        .await
        .is_err());
    assert!(app.set_syslog_config(json!({"port":0}), 1).await.is_err());
    app.shutdown().await;
    drop(app);
    let app = launch().await.unwrap();
    assert_eq!(app.syslog_config().await["config"]["port"], 5514);
    assert_eq!(app.syslog_config().await["revision"], 1);
    assert_eq!(app.0.state.settings.lock().await.theme, "dark");
    assert_ne!(
        fs::read_to_string(dir.path().join("access-token")).unwrap(),
        code
    );
    assert_eq!(
        client
            .get(format!("{}/api/v2/status", app.origin()))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    app.shutdown().await;
}

#[tokio::test]
async fn runtime_idempotent_and_shutdown_releases_socket() {
    let dir = tempfile::tempdir().unwrap();
    let app = Service::desktop(dir.path().to_owned()).await.unwrap();
    let client = local_client();
    let token = login(&client, &app, &launch_code(&app, "/")).await;
    let held = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = held.local_addr().unwrap();
    let root = format!("{}/api/v2", app.origin());
    let config = json!({"port":addr.port(),"enableUdp":false,"enableTcp":true});
    for expected in [200, 409] {
        let result = client
            .put(format!("{root}/syslog/config"))
            .header("If-Match", "0")
            .bearer_auth(&token)
            .json(&config)
            .send()
            .await
            .unwrap();
        assert_eq!(result.status().as_u16(), expected);
    }
    let start = || {
        client
            .put(format!("{root}/syslog/runtime"))
            .bearer_auth(&token)
            .json(&json!({"running":true,"revision":1}))
            .send()
    };
    assert_eq!(start().await.unwrap().status(), 400);
    drop(held);
    for _ in 0..2 {
        assert_eq!(start().await.unwrap().status(), 200);
    }
    assert!(app.running().await);
    app.shutdown().await;
    assert!(TcpListener::bind(addr).await.is_ok());
    assert!(!app.running().await);
}
