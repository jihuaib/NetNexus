use netnexus_api::Service;
use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use std::{
    fs,
    net::{TcpListener, UdpSocket},
    path::Path,
};

struct Session {
    client: Client,
    token: String,
    api: String,
}

impl Session {
    async fn login(service: &Service, code: &str) -> Self {
        let client = Client::builder().no_proxy().build().unwrap();
        let api = format!("{}/api/v2", service.origin());
        let result = client
            .post(format!("{api}/session"))
            .json(&json!({"code":code}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        Self {
            client,
            api,
            token: result["data"]["token"].as_str().unwrap().to_owned(),
        }
    }

    async fn window(service: &Service, route: &str) -> Self {
        let url = url::Url::parse(&service.window_url(route)).unwrap();
        let (_, code) = url::form_urlencoded::parse(url.fragment().unwrap().as_bytes())
            .find(|(key, _)| key == "bootstrap")
            .unwrap();
        Self::login(service, &code).await
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        revision: Option<u64>,
        data: Value,
        expected: StatusCode,
    ) -> Value {
        let mut request = self
            .client
            .request(method, format!("{}/{path}", self.api))
            .bearer_auth(&self.token);
        if let Some(rev) = revision {
            request = request.header("If-Match", rev);
        }
        if !data.is_null() {
            request = request.json(&data);
        }
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), expected, "{path}");
        let mut body = response.json::<Value>().await.unwrap();
        assert!(!body.to_string().contains("private-test-password"));
        body["data"].take()
    }

    async fn get(&self, path: &str) -> Value {
        self.request(Method::GET, path, None, Value::Null, StatusCode::OK)
            .await
    }

    async fn save(&self, path: &str, revision: u64, data: Value) -> Value {
        self.request(Method::PUT, path, Some(revision), data, StatusCode::OK)
            .await
    }
}

async fn server(dir: &Path) -> (Service, Session) {
    let app = Service::server_with_transfers(
        dir.to_owned(),
        "127.0.0.1:0".parse().unwrap(),
        true,
        None,
        true,
    )
    .await
    .unwrap();
    let session =
        Session::login(&app, &fs::read_to_string(dir.join("access-token")).unwrap()).await;
    (app, session)
}

#[tokio::test]
async fn shared_service_revisions_credentials_and_listener_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let (app, session) = server(dir.path()).await;
    let root = dir.path().canonicalize().unwrap().join("transfers");
    assert_eq!(session.get("status").await["transferRoot"], json!(root));
    assert_eq!(session.get("ftp/config").await["config"]["port"], 21);
    assert_eq!(session.get("tftp/config").await["config"]["port"], 69);
    for forbidden in [dir.path().to_owned(), root.join("..")] {
        session
            .request(
                Method::PUT,
                "tftp/config",
                Some(0),
                json!({"rootDir":forbidden}),
                StatusCode::BAD_REQUEST,
            )
            .await;
    }
    let ftp_port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let tftp_port = UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let ftp = json!({"port":ftp_port});
    let tftp = json!({"port":tftp_port,"rootDir":root,"allowWrite":false});
    session.save("ftp/config", 0, ftp.clone()).await;
    session.save("tftp/config", 0, tftp.clone()).await;
    session
        .request(
            Method::PUT,
            "ftp/config",
            Some(0),
            ftp.clone(),
            StatusCode::CONFLICT,
        )
        .await;
    session
        .save("ftp/settings", 0, json!({"maxFtpUser":20}))
        .await;
    let user = json!({"username":"operator","rootDir":root,"password":"private-test-password"});
    let saved = session.save("ftp/users", 1, user).await;
    assert_eq!(saved["maxFtpUser"], 20);
    assert_eq!(
        saved["users"],
        json!([{"username":"operator","rootDir":root}])
    );
    session
        .request(
            Method::DELETE,
            "ftp/users",
            Some(1),
            json!({"username":"operator"}),
            StatusCode::CONFLICT,
        )
        .await;
    for name in ["settings.json", "ftp-users.enc"] {
        let file = fs::read(dir.path().join(name)).unwrap();
        assert!(!String::from_utf8_lossy(&file).contains("private-test-password"));
    }
    app.shutdown().await;
    drop(app);

    let (app, session) = server(dir.path()).await;
    assert_eq!(session.get("ftp/users").await, saved);
    assert_eq!(session.get("ftp/config").await["config"], ftp);
    assert_eq!(
        session.get("tftp/config").await["config"]["allowWrite"],
        false
    );
    for (protocol, config) in [("ftp", ftp), ("tftp", tftp)] {
        let runtime = format!("{protocol}/runtime");
        assert_eq!(session.get(&runtime).await["running"], false);
        let mut start = json!({"running":true,"revision":1});
        if protocol == "ftp" {
            start["user"] = saved["users"][0].clone();
        }
        let active = session
            .request(Method::PUT, &runtime, None, start, StatusCode::OK)
            .await;
        assert_eq!(active["running"], true);
        session
            .request(
                Method::PUT,
                &format!("{protocol}/config"),
                Some(1),
                config,
                StatusCode::CONFLICT,
            )
            .await;
    }
    assert!(app.running().await);
    app.shutdown().await;
    assert!(!app.running().await);
    TcpListener::bind(("127.0.0.1", ftp_port)).unwrap();
    UdpSocket::bind(("127.0.0.1", tftp_port)).unwrap();
}

#[tokio::test]
async fn only_the_desktop_operator_can_select_a_directory() {
    let instance = tempfile::tempdir().unwrap();
    let share = tempfile::tempdir().unwrap();
    let selected = share.path().canonicalize().unwrap();
    let path = selected.clone();
    let app = Service::desktop_with_dialogs(
        instance.path().to_owned(),
        |_, _| unreachable!(),
        move || Ok(Some(path.clone())),
    )
    .await
    .unwrap();
    let operator = Session::window(&app, "/").await;
    let monitor = Session::window(&app, "/monitor/syslog-message-log").await;
    for path in [
        "ftp/config",
        "ftp/users",
        "ftp/clients",
        "tftp/runtime",
        "tftp/transfers",
    ] {
        monitor
            .request(Method::GET, path, None, Value::Null, StatusCode::FORBIDDEN)
            .await;
    }
    monitor
        .request(
            Method::POST,
            "transfers/directory",
            None,
            json!({}),
            StatusCode::FORBIDDEN,
        )
        .await;
    let tftp = json!({"rootDir":selected});
    operator
        .request(
            Method::PUT,
            "tftp/config",
            Some(0),
            tftp.clone(),
            StatusCode::BAD_REQUEST,
        )
        .await;
    let picked = operator
        .request(
            Method::POST,
            "transfers/directory",
            None,
            json!({}),
            StatusCode::OK,
        )
        .await;
    assert_eq!(picked["filePaths"], json!([selected]));
    operator.save("tftp/config", 0, tftp).await;
    app.shutdown().await;
}
