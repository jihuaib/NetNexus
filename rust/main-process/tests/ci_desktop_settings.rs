//! Real loopback permissions, settings revisions and desktop actions. The native
//! boundary records calls instead of launching a WebView or installing software.
use netnexus_api::{
    DesktopActions, DesktopUpdater, Service, UpdatePhase, UpdateProgress, UpdateStatus,
    WebviewInfo, WiresharkAction,
};
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::sync::watch;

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

struct Windows(Arc<AtomicUsize>);

impl DesktopActions for Windows {
    fn webview_info(&self) -> WebviewInfo {
        WebviewInfo {
            tauri: "2",
            engine: "test",
            version: None,
        }
    }
    fn open_developer_tools(&self) -> anyhow::Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn wireshark(&self, _: WiresharkAction) -> anyhow::Result<Value> {
        panic!("unexpected unrelated action")
    }
}

#[tokio::test]
async fn system_developer_options_window() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::desktop(dir.path().into()).await.unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let client = Client::builder().no_proxy().build().unwrap();
    let root = format!("{}/api/v2/desktop/developer-options", service.origin());
    let operator = login(&service, &client, "/").await;
    let monitor = login(&service, &client, "/monitor/process-resource-manager").await;
    let send = |token: &str| client.post(&root).bearer_auth(token).send();
    assert_eq!(
        send(&operator).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    service
        .register_desktop_actions(Windows(calls.clone()))
        .unwrap();
    assert_eq!(
        send(&monitor).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    send(&operator).await.unwrap().error_for_status().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let next = login(&service, &client, "/").await;
    send(&next).await.unwrap().error_for_status().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    service.shutdown().await;
}

struct Updates {
    reason: Option<&'static str>,
    progress: watch::Receiver<UpdateProgress>,
    checks: Arc<AtomicUsize>,
}

impl DesktopUpdater for Updates {
    fn status(&self) -> UpdateStatus {
        let p = self.progress.borrow();
        UpdateStatus {
            disabled_reason: self.reason,
            busy: p.busy(),
            text: p.status_text.clone(),
        }
    }
    fn check(&self) {
        self.checks.fetch_add(1, Ordering::SeqCst);
    }
    fn subscribe(&self) -> Option<watch::Receiver<UpdateProgress>> {
        Some(self.progress.clone())
    }
}

#[tokio::test]
async fn updater_linux_policy() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::desktop(dir.path().into()).await.unwrap();
    let client = Client::builder().no_proxy().build().unwrap();
    let endpoint = format!("{}/api/v2/desktop/updates", service.origin());
    let operator = login(&service, &client, "/").await;
    let checks = Arc::new(AtomicUsize::new(0));
    let reason = "Linux 桌面版请通过发布的 .deb 安装包升级。";
    service
        .register_updater(Updates {
            reason: Some(reason),
            progress: watch::channel(UpdateProgress::default()).1,
            checks: checks.clone(),
        })
        .unwrap();
    let state = client
        .get(&endpoint)
        .bearer_auth(&operator)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let policy = &state["data"];
    assert_eq!(policy["message"], reason);
    for key in [
        "automaticUpdatesSupported",
        "autoCheckOnStartup",
        "autoDownload",
        "busy",
    ] {
        assert_eq!(policy[key], false, "{key}");
    }
    let save = client
        .put(&endpoint)
        .bearer_auth(&operator)
        .header("If-Match", policy["revision"].as_u64().unwrap())
        .json(&json!({"autoCheckOnStartup":true,"autoDownload":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(save.status(), StatusCode::FORBIDDEN);
    for action in ["download", "request-install"] {
        let result = client
            .post(format!("{endpoint}/{action}"))
            .bearer_auth(&operator)
            .send()
            .await
            .unwrap();
        assert_eq!(result.status(), StatusCode::BAD_REQUEST);
        assert_eq!(result.json::<Value>().await.unwrap()["status"], "error");
    }
    assert_eq!(checks.load(Ordering::SeqCst), 0);
    service.shutdown().await;
}

#[tokio::test]
async fn update_release_notes() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::desktop(dir.path().into()).await.unwrap();
    let client = Client::builder().no_proxy().build().unwrap();
    let endpoint = format!("{}/api/v2/desktop/updates", service.origin());
    let operator = login(&service, &client, "/").await;
    let monitor = login(&service, &client, "/monitor/process-resource-manager").await;
    let checks = Arc::new(AtomicUsize::new(0));
    let (tx, progress) = watch::channel(UpdateProgress::default());
    service
        .register_updater(Updates {
            reason: None,
            progress,
            checks: checks.clone(),
        })
        .unwrap();
    let check = |token: &str| {
        client
            .post(format!("{endpoint}/check"))
            .bearer_auth(token)
            .send()
    };
    assert_eq!(
        check(&monitor).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(checks.load(Ordering::SeqCst), 0);
    check(&operator).await.unwrap().error_for_status().unwrap();
    assert_eq!(checks.load(Ordering::SeqCst), 1);
    for (sequence, phase, notes, busy) in [
        (1, UpdatePhase::Available, Some("新版修复说明。"), false),
        (2, UpdatePhase::Downloading, Some("新版修复说明。"), true),
        (3, UpdatePhase::Ready, Some("新版修复说明。"), false),
        (4, UpdatePhase::Checking, None, true),
        (5, UpdatePhase::Current, None, false),
        (6, UpdatePhase::Failed, None, false),
    ] {
        tx.send_replace(UpdateProgress {
            sequence,
            phase,
            version: notes.map(|_| "5.0.7".into()),
            release_notes: notes.map(str::to_owned),
            ..Default::default()
        });
        let state = client
            .get(&endpoint)
            .bearer_auth(&operator)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(state["data"]["busy"], busy);
        assert_eq!(
            state["data"]["progress"],
            serde_json::to_value(tx.borrow().clone()).unwrap()
        );
        assert_eq!(state["data"]["progress"]["releaseNotes"], json!(notes));
    }
    assert_eq!(checks.load(Ordering::SeqCst), 1);
    service.shutdown().await;
}
