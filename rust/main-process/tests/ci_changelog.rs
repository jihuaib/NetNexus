//! test/ci/changelog_state.js through the real settings store and desktop HTTP grant.
use netnexus_api::Service;
use netnexus_core::Runtime;
use netnexus_storage::Store;
use reqwest::{Client, Response, StatusCode};
use serde_json::{json, Value};
use std::{fs, path::Path, sync::Arc};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const HISTORY: [&str; 4] = ["2.0.0", "2.0.1", "2.1.0", "3.0.0"];

fn state(version: &str, seen: bool) -> Value {
    json!({"version":version,"shouldShow":!seen})
}

#[tokio::test]
async fn changelog_version_history() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path().to_owned()).unwrap());
    let file = dir.path().join("settings.json");
    let open = || Runtime::new(store.clone(), true).unwrap();
    for version in HISTORY {
        let before = fs::read(&file).ok();
        let first = open();
        assert!(!first.settings.changelog_seen(version).await);
        first.shutdown().await;
        drop(first);
        let second = open();
        assert!(!second.settings.changelog_seen(version).await);
        assert_eq!(
            fs::read(&file).ok(),
            before,
            "checking startup state must not consume the first display"
        );
        second.settings.mark_changelog_seen(version).await.unwrap();
        second.shutdown().await;
        drop(second);
        let reopened = open();
        assert!(reopened.settings.changelog_seen(version).await);
        let saved = fs::read(&file).unwrap();
        reopened
            .settings
            .mark_changelog_seen(version)
            .await
            .unwrap();
        assert_eq!(fs::read(&file).unwrap(), saved);
        reopened.shutdown().await;
    }
    let saved: Value = store.load().unwrap();
    assert_eq!(saved["seen_changelogs"], json!(HISTORY));
    let runtime = open();
    runtime.settings.set_theme("dark".into()).await.unwrap();
    runtime.shutdown().await;
    drop(runtime);
    let reopened = open();
    for version in HISTORY {
        assert!(reopened.settings.changelog_seen(version).await);
    }
    reopened.shutdown().await;
}

struct Desktop {
    app: Service,
    client: Client,
    token: String,
    url: String,
}

impl Desktop {
    async fn open(dir: &Path) -> Self {
        let app = Service::desktop(dir.to_owned()).await.unwrap();
        let window = url::Url::parse(&app.window_url("/")).unwrap();
        let code = url::form_urlencoded::parse(window.fragment().unwrap().as_bytes())
            .find(|(name, _)| name == "bootstrap")
            .unwrap()
            .1;
        let root = format!("{}/api/v2", app.origin());
        let client = Client::builder().no_proxy().build().unwrap();
        let login: Value = client
            .post(format!("{root}/session"))
            .json(&json!({"code":code}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        Self {
            app,
            client,
            token: login["data"]["token"].as_str().unwrap().to_owned(),
            url: format!("{root}/desktop/changelog"),
        }
    }

    async fn read(&self) -> Value {
        let result: Value = self
            .client
            .get(&self.url)
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(result["status"], "success");
        result["data"].clone()
    }

    async fn write(&self, body: Value) -> Response {
        self.client
            .put(&self.url)
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    async fn close(self) {
        self.app.shutdown().await;
    }
}

#[tokio::test]
async fn changelog_desktop_validation_and_write_failure() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    let previous = format!(
        "{}.99.0",
        VERSION.split('.').next().unwrap().parse::<u32>().unwrap() - 1
    );
    let mut saved = serde_json::to_value(netnexus_core::Settings::default()).unwrap();
    saved["seen_changelogs"] = json!([previous]);
    let original = serde_json::to_vec(&saved).unwrap();
    fs::write(&file, &original).unwrap();
    let desktop = Desktop::open(dir.path()).await;
    assert_eq!(desktop.read().await, state(VERSION, false));
    assert_eq!(desktop.read().await, state(VERSION, false));
    assert_eq!(fs::read(&file).unwrap(), original);
    for body in [
        json!({}),
        json!({"version":null}),
        json!({"version":{}}),
        json!({"version":[]}),
        json!({"version":5}),
        json!({"version":""}),
        json!({"version":"0.0.0"}),
        json!({"version":format!("{VERSION} ")}),
    ] {
        let result = desktop.write(body.clone()).await;
        if body["version"].is_string() {
            assert_eq!(result.status(), StatusCode::BAD_REQUEST);
            assert_eq!(result.json::<Value>().await.unwrap()["status"], "error");
        } else {
            assert_eq!(result.status(), StatusCode::UNPROCESSABLE_ENTITY);
        }
        assert_eq!(desktop.read().await, state(VERSION, false));
        assert_eq!(fs::read(&file).unwrap(), original);
    }

    // A directory cannot be replaced by the atomic file commit, even as root.
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    let mark = json!({"version":VERSION});
    let failed = desktop.write(mark.clone()).await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let failed: Value = failed.json().await.unwrap();
    assert_eq!(failed["status"], "error");
    assert_eq!(failed["msg"], "本地服务操作失败");
    assert_eq!(desktop.read().await, state(VERSION, false));
    fs::remove_dir(&file).unwrap();
    fs::write(&file, original).unwrap();
    for _ in 0..2 {
        let response = desktop.write(mark.clone()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.json::<Value>().await.unwrap()["status"], "success");
        assert_eq!(desktop.read().await, state(VERSION, true));
    }
    let contents = fs::read(&file).unwrap();
    let saved: Value = serde_json::from_slice(&contents).unwrap();
    assert_eq!(saved["seen_changelogs"], json!([previous, VERSION]));
    desktop.close().await;
    let reopened = Desktop::open(dir.path()).await;
    assert_eq!(reopened.read().await, state(VERSION, true));
    assert_eq!(fs::read(&file).unwrap(), contents);
    reopened.close().await;
}

#[tokio::test]
async fn changelog_corrupt_and_invalid_history_at_startup() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path().to_owned()).unwrap());
    let file = dir.path().join("settings.json");
    let runtime = Runtime::new(store.clone(), true).unwrap();
    runtime.settings.mark_changelog_seen(VERSION).await.unwrap();
    runtime.shutdown().await;
    drop(runtime);
    let original = fs::read(&file).unwrap();
    let mut invalid: Value = serde_json::from_slice(&original).unwrap();
    invalid["seen_changelogs"] = json!({});
    for bytes in [b"{".to_vec(), serde_json::to_vec(&invalid).unwrap()] {
        fs::write(&file, &bytes).unwrap();
        let err = Runtime::new(store.clone(), true)
            .err()
            .expect("corrupt history must fail to load");
        assert!(err.to_string().contains("settings.json"), "{err:?}");
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }
    fs::write(&file, original).unwrap();
    let runtime = Runtime::new(store, true).unwrap();
    assert!(runtime.settings.changelog_seen(VERSION).await);
    runtime.shutdown().await;
}
