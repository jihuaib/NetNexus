//! YANG host cases from test/ci. Exercise the public service boundary with a
//! separate store per case, including requests that must work without a worker.
use netnexus_contracts::yang::RESOURCES;
use netnexus_core::{Event, Runtime, Subscription};
use netnexus_storage::{Secrets, Store};
use serde_json::{json, Value};
use std::{fs, sync::Arc};
use tempfile::TempDir;

fn open(directory: &TempDir) -> Runtime {
    let store = Store::open(directory.path().to_owned()).unwrap();
    Runtime::new(Arc::new(store), true).unwrap()
}

async fn request(
    runtime: &Runtime,
    op: &str,
    input: Value,
    scope: Option<&str>,
) -> anyhow::Result<Value> {
    let resource = RESOURCES.iter().find(|res| res.operation == op).unwrap();
    let result = runtime.yang.request(*resource, input, scope).await?;
    assert_eq!(result["status"], "success", "{op}: {result}");
    Ok(result["data"].clone())
}

async fn call(runtime: &Runtime, op: &str, data: Value) -> Value {
    request(runtime, op, data, None).await.unwrap()
}

fn profile(id: &str) -> Value {
    json!({"id":id,"host":"192.0.2.1","username":"netconf","authMethod":"password"})
}

fn event(receiver: &mut Subscription, expected: &str) -> Value {
    let Event::Yang { name, data } = receiver.try_recv().unwrap() else {
        panic!("expected {expected}");
    };
    assert_eq!(name.as_ref(), expected);
    (*data).clone()
}

#[tokio::test]
async fn yang_netconf_timeout_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(&dir);
    for (id, requested, expected) in [
        ("timeout-router", None, 300000),
        ("explicit-router", Some(30000), 30000),
        ("custom-router", Some(180000), 180000),
    ] {
        let mut data = profile(id);
        if let Some(ms) = requested {
            data["rpcTimeout"] = json!(ms);
        }
        let saved = call(&runtime, "saveProfile", data).await;
        assert_eq!(saved["rpcTimeout"], expected);
        assert_eq!(saved["connectTimeout"], 15000);
        assert_eq!(saved["port"], 830);
    }
    let before = call(&runtime, "listProfiles", json!({})).await;
    runtime.shutdown().await;
    drop(runtime);
    let reopened = open(&dir);
    assert_eq!(call(&reopened, "listProfiles", json!({})).await, before);
}

#[tokio::test]
async fn yang_secure_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(&dir);
    let mut data = profile("router-a");
    let password = "netconf-fixture-password";
    data["password"] = json!(password);
    data["rememberCredentials"] = json!(true);
    let saved = call(&runtime, "saveProfile", data).await;
    assert_eq!(saved["hasSavedCredentials"], true);
    assert!(saved.get("password").is_none());
    assert!(saved.get("passwordEncrypted").is_none());
    let key = dir.path().join("credentials.key");
    let archive = dir.path().join("netconf-profiles.enc");
    let key_bytes = fs::read(&key).unwrap();
    assert_eq!(key_bytes.len(), 32);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&key).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let first = fs::read(&archive).unwrap();
    assert!(!String::from_utf8_lossy(&first).contains(password));
    let secrets = Secrets::new(dir.path());
    let decoded: Value = secrets.load_netconf().unwrap();
    assert_eq!(decoded["credentials"]["router-a"]["password"], password);
    assert_eq!(decoded["profiles"][0], saved);
    secrets.save_netconf(&decoded).unwrap();
    assert_ne!(fs::read(&archive).unwrap(), first);
    runtime.shutdown().await;
    drop(runtime);
    let runtime = open(&dir);
    let listed = call(&runtime, "listProfiles", json!({})).await;
    assert_eq!(listed["profiles"], json!([saved]));
    assert!(!listed.to_string().contains(password));
    assert_eq!(fs::read(&key).unwrap(), key_bytes);
    let mut changed = saved.clone();
    changed["host"] = json!("192.0.2.2");
    let updated = call(&runtime, "saveProfile", changed).await;
    assert_eq!(updated["hasSavedCredentials"], false);
    assert!(request(&runtime, "saveProfile", saved, None).await.is_err());
    assert_eq!(
        secrets.load_netconf::<Value>().unwrap()["credentials"],
        json!({})
    );

    let mut key_profile = profile("router-b");
    key_profile["authMethod"] = json!("privateKey");
    key_profile["privateKey"] = json!("private-key-fixture");
    key_profile["passphrase"] = json!("test-passphrase");
    key_profile["rememberCredentials"] = json!(true);
    let saved = call(&runtime, "saveProfile", key_profile).await;
    assert_eq!(saved["hasSavedCredentials"], true);
    assert!(saved.get("privateKey").is_none());
    assert!(saved.get("passphrase").is_none());
    let decoded: Value = secrets.load_netconf().unwrap();
    assert_eq!(
        decoded["credentials"]["router-b"]["passphrase"],
        "test-passphrase"
    );
    let mut changed = saved.clone();
    changed["privateKeyPath"] = json!("new-key");
    assert_eq!(
        call(&runtime, "saveProfile", changed).await["hasSavedCredentials"],
        false
    );
    assert_eq!(
        secrets.load_netconf::<Value>().unwrap()["credentials"],
        json!({})
    );

    // A malformed key must never be replaced while opening an existing archive.
    fs::write(&key, &key_bytes[..31]).unwrap();
    assert!(request(&runtime, "listProfiles", json!({}), None)
        .await
        .is_err());
    assert_eq!(fs::read(&key).unwrap(), &key_bytes[..31]);
}

fn notification(sequence: usize) -> Value {
    json!({"profileId":"notification-router", "sessionId":"101","subscriptionId":"local-subscription-1",
        "publisherSubscriptionId":"77","eventName":"link-change","namespace":"urn:example:events",
        "xml":format!("<notification><sequence>{sequence}</sequence></notification>")})
}

#[tokio::test]
async fn yang_netconf_notification_backend() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(&dir);
    let subscription = json!({"subscriptionId":"local-subscription-1","publisherSubscriptionId":"77",
        "profileId":"notification-router","sessionId":"101","state":"ACTIVE","targetType":"stream",
        "stream":"NETCONF","filter":{"type":"xpath","select":"/events/link-change"}});
    runtime
        .yang
        .relay("netconf:subscriptionEvent", subscription.clone());
    let mut receiver = runtime.subscribe();
    runtime.yang.relay("netconf:notification", notification(1));
    let summary = event(&mut receiver, "netconf:notificationSummary");
    assert_eq!(summary["total"], 1);
    assert_eq!(summary["unread"], 1);
    assert_eq!(summary["lastEventName"], "link-change");
    assert!(!summary.to_string().contains("<notification>"));
    let record = event(&mut receiver, "netconf:notification");
    assert!(record["id"]
        .as_str()
        .unwrap()
        .starts_with("netconf-notification-"));
    assert_eq!(record["historyId"], record["id"]);
    assert_eq!(record["read"], false);
    assert_eq!(record["xml"], notification(1)["xml"]);
    let history = call(&runtime, "getNotificationHistory", json!({})).await;
    assert_eq!(history["notifications"], json!([record]));
    assert_eq!(history["subscriptions"], json!([subscription]));
    assert_eq!(
        history["limits"],
        json!({"maxRecords":500,"maxTotalBytes":16*1024*1024,
        "maxXmlBytes":2*1024*1024,"maxSubscriptions":256})
    );
    drop(receiver);
    runtime.yang.relay("netconf:notification", notification(2));
    assert_eq!(
        call(&runtime, "getNotificationHistory", json!({})).await["total"],
        2
    );
    let mut oversized = notification(3);
    oversized["xml"] = json!("数".repeat(700000));
    runtime.yang.relay("netconf:notification", oversized);
    let history = call(&runtime, "getNotificationHistory", json!({})).await;
    let first = &history["notifications"][0];
    assert_eq!(first["xmlTruncated"], true);
    assert!(first["xml"].as_str().unwrap().len() <= 2 * 1024 * 1024);
    for seq in 4..=505 {
        runtime
            .yang
            .relay("netconf:notification", notification(seq));
    }
    let scope = json!({"kind":"profile","profileId":"notification-router"});
    let history = call(&runtime, "getNotificationHistory", json!({"scope":scope})).await;
    assert_eq!(history["notifications"].as_array().unwrap().len(), 500);
    assert_eq!(history["subscriptions"].as_array().unwrap().len(), 1);
    assert_eq!(history["summary"]["total"], 500);
    assert_eq!(history["summary"]["received"], 505);
    assert_eq!(history["summary"]["dropped"], 5);
    assert_eq!(history["notifications"][0]["xml"], notification(505)["xml"]);
    assert_eq!(history["notifications"][499]["xml"], notification(6)["xml"]);
    let id = &history["notifications"][0]["id"];
    let one = call(&runtime, "markNotificationRead", json!({"id":id})).await;
    assert_eq!(one["updated"], 1);
    assert_eq!(one["summary"]["unread"], 499);
    let all = call(&runtime, "markNotificationRead", json!({"scope":scope})).await;
    assert_eq!(all["updated"], 499);
    assert_eq!(all["summary"]["unread"], 0);
    assert!(
        request(&runtime, "deleteNotificationHistory", json!({}), None)
            .await
            .is_err()
    );
    let deleted = call(&runtime, "deleteNotificationHistory", json!({"id":id})).await;
    assert_eq!(deleted["removed"], 1);
    assert_eq!(deleted["summary"]["total"], 499);
    let mut receiver = runtime.subscribe();
    assert!(request(
        &runtime,
        "requestNotificationAction",
        json!({"operation":"invalid"}),
        None
    )
    .await
    .is_err());
    assert!(receiver.is_empty());
    let action = call(
        &runtime,
        "requestNotificationAction",
        json!({"operation":"modify-subscription",
        "profileId":"notification-router","sessionId":"101","subscriptionId":"local-subscription-1",
        "untrustedExtraField":"ignored"}),
    )
    .await;
    assert_eq!(action["accepted"], true);
    let forwarded = event(&mut receiver, "netconf:notificationAction");
    assert_eq!(forwarded["operation"], "modify-subscription");
    assert_eq!(forwarded["profileId"], "notification-router");
    assert_eq!(forwarded["deviceSubscriptionId"], "77");
    assert_eq!(forwarded["filter"], subscription["filter"]);
    assert!(forwarded.get("untrustedExtraField").is_none());
    let clear = call(&runtime, "clearNotificationHistory", json!({})).await;
    assert_eq!(clear["removed"], 499);
    assert_eq!(clear["summary"]["total"], 0);
    assert_eq!(
        call(&runtime, "getNotificationSummary", json!({})).await["total"],
        0
    );
}

#[tokio::test]
async fn yang_process_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(&dir);
    let data = json!({"profileId":"router-a"});
    let models = netnexus_yang::Yang::new(dir.path().into());
    let imported = models
        .perform(
            "importFiles",
            json!({"profileId":"router-a",
        "files":["module offline { namespace 'urn:offline'; prefix o; }"]}),
        )
        .await;
    assert_eq!(imported["data"]["summary"]["imported"], 1);
    assert_eq!(call(&runtime, "listModules", data.clone()).await, json!([]));
    assert_eq!(
        call(&runtime, "getWorkspace", data.clone()).await["modules"],
        json!([])
    );
    assert_eq!(
        call(&runtime, "getSessionState", data.clone()).await["connected"],
        false
    );
    assert_eq!(
        call(&runtime, "getCompilerStatus", json!({})).await["available"],
        false
    );
    assert!(request(&runtime, "compile", data.clone(), None)
        .await
        .is_err());
    assert_eq!(
        call(&runtime, "getRuntimeState", json!({})).await["processRunning"],
        false
    );
    assert!(runtime.worker_pids().is_empty());
    assert_eq!(
        models.perform("getWorkspace", data).await["data"]["summary"]["moduleCount"],
        1
    );
}

#[tokio::test]
async fn yang_netconf_lifecycle_queue() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(&dir);
    let models = netnexus_yang::Yang::new(dir.path().into());
    for id in ["router-a", "router-b", "router-c"] {
        let saved = call(&runtime, "saveProfile", profile(id)).await;
        assert_eq!(saved["revision"], 1);
        let imported = models
            .perform(
                "importFiles",
                json!({"profileId":id,
            "files":["module offline { namespace 'urn:offline'; prefix o; }"]}),
            )
            .await;
        assert_eq!(imported["data"]["summary"]["imported"], 1);
        runtime.yang.relay(
            "netconf:notification",
            json!({"profileId":id,"eventName":"link-change"}),
        );
    }
    let delete = |id: &'static str| {
        call(
            &runtime,
            "deleteProfile",
            json!({"profileId":id,"revision":1}),
        )
    };
    // The first deletion yields while deleting its workspace. A second
    // deletion and save must be queued without cancelling either deletion.
    let (a, c, b) = tokio::join!(biased; delete("router-a"),delete("router-c"),
        call(&runtime,"saveProfile",json!({"id":"router-b","revision":1,"name":"new name"})));
    assert_eq!(a, true);
    assert_eq!(c, true);
    assert_eq!(b["revision"], 2);
    assert_eq!(
        call(&runtime, "listProfiles", json!({})).await["profiles"],
        json!([b])
    );
    for (id, count) in [("router-a", 0), ("router-c", 0), ("router-b", 1)] {
        let data = json!({"profileId":id});
        assert_eq!(
            models.perform("getWorkspace", data.clone()).await["data"]["summary"]["moduleCount"],
            count
        );
        assert_eq!(
            call(&runtime, "getNotificationHistory", data).await["total"],
            count
        );
    }
    assert!(request(
        &runtime,
        "deleteProfile",
        json!({"profileId":"router-b","revision":1}),
        None
    )
    .await
    .is_err());
    assert_eq!(
        call(&runtime, "listProfiles", json!({})).await["profiles"],
        json!([b])
    );
}

#[tokio::test]
async fn yang_netconf_multi_window_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(&dir);
    let mut primary = runtime.subscribe();
    let mut detached = runtime.subscribe();
    let a = call(&runtime, "saveProfile", profile("a")).await;
    call(&runtime, "saveProfile", profile("b")).await;
    let listed = request(&runtime, "listProfiles", json!({}), Some("a"))
        .await
        .unwrap();
    assert_eq!(listed["profiles"], json!([a]));
    assert!(request(
        &runtime,
        "getSessionState",
        json!({"profileId":"b"}),
        Some("a")
    )
    .await
    .is_err());
    let state = json!({"profileId":"a","status":"connected"});
    runtime.yang.relay("netconf:sessionEvent", state.clone());
    assert_eq!(event(&mut primary, "netconf:sessionEvent"), state);
    assert_eq!(event(&mut detached, "netconf:sessionEvent"), state);
    drop(detached);
    let progress = json!({"profileId":"a","action":"compile","percent":100});
    runtime.yang.relay("yang:taskProgress", progress.clone());
    assert_eq!(event(&mut primary, "yang:taskProgress"), progress);
    assert_eq!(
        call(&runtime, "getRuntimeState", json!({})).await["activeProfileId"],
        "a"
    );
    runtime.yang.lost();
    assert_eq!(
        event(&mut primary, "yang:runtimeChanged")["activeProfileId"],
        ""
    );
}

#[tokio::test]
async fn yang_notification_history() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(&dir);
    for id in ["a", "b"] {
        runtime.yang.relay(
            "netconf:subscriptionEvent",
            json!({"profileId":id,"sessionId":"101",
            "subscriptionId":"common","state":"ACTIVE"}),
        );
        for seq in 1..=3 {
            runtime.yang.relay(
                "netconf:notification",
                json!({"id":format!("{id}-{seq}"),"profileId":id,
                "sessionId":"101","subscriptionId":"common","eventName":"change"}),
            );
        }
    }
    let scope = json!({"scope":{"kind":"subscription","profileId":"a","sessionId":"101","subscriptionId":"common"}});
    let snapshot = call(&runtime, "getNotificationHistory", scope.clone()).await;
    assert_eq!(snapshot["total"], 3);
    assert_eq!(snapshot["notifications"][0]["sourceEventId"], "a-3");
    assert_eq!(snapshot["subscriptions"][0]["state"], "ACTIVE");
    let id = &snapshot["notifications"][0]["id"];
    assert_eq!(
        call(&runtime, "markNotificationRead", json!({"ids":[id]})).await["updated"],
        1
    );
    runtime.yang.lost();
    let restored = call(&runtime, "getNotificationHistory", scope.clone()).await;
    assert_eq!(restored["notifications"][0]["read"], true);
    assert_eq!(restored["subscriptions"][0]["state"], "TERMINATED");
    assert_eq!(
        call(&runtime, "deleteNotificationHistory", json!({"id":id})).await["removed"],
        1
    );
    assert_eq!(
        call(&runtime, "clearNotificationHistory", scope).await["removed"],
        2
    );
    let rest = call(&runtime, "getNotificationHistory", json!({})).await;
    assert_eq!(rest["total"], 3);
    assert_eq!(rest["summary"]["unread"], 3);
    assert!(rest["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["profileId"] == "b"));
}
