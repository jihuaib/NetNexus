//! YANG worker task progress, profile restoration and device downloads.
use netnexus_yang::{models::Models, Yang};
use serde_json::json;
use std::{collections::HashSet, sync::Arc};

const SYSTEM: &str = "example-system";
const PROFILE: &str = "download-router";
const INITIAL_PASSWORD: &str = "NETCONF RPC failed: No permission to do the operation due to \
    the initial password, please change it.";

fn schema(name: &str) -> &'static str {
    match name {
        "example-system" => {
            r#"module example-system { namespace "urn:example:system";
            prefix es;
            include example-system-part { revision-date 2026-02-01; }
            import example-types { prefix et; revision-date 2026-01-01; }
            revision 2026-02-01;
            container system { leaf hostname { type et:label; } }
        }"#
        }
        "example-system-part" => {
            r#"submodule example-system-part {
            belongs-to example-system { prefix es; }
            import example-common { prefix ec; revision-date 2025-12-01; }
            revision 2026-02-01;
            container details { leaf label { type ec:label; } }
        }"#
        }
        "example-types" => {
            r#"module example-types { namespace "urn:example:types";
            prefix et;
            import example-common { prefix ec; revision-date 2025-12-01; }
            revision 2026-01-01;
            typedef label { type ec:label; }
        }"#
        }
        "example-common" => {
            r#"module example-common { namespace "urn:example:common";
            prefix ec;
            revision 2025-12-01;
            typedef label { type string; }
        }"#
        }
        _ => panic!("unexpected get-schema request for {name}"),
    }
}

#[tokio::test]
async fn yang_netconf_app_download() {
    let dir = tempfile::tempdir().unwrap();
    let models = Arc::new(Models::new(dir.path().into()));
    let inventory = json!({"source":"rfc8525","modules":[
        {"name":SYSTEM,"revision":"2026-02-01","submodules":[
            {"name":"example-system-part","revision":"2026-02-01","format":"yang"}
        ]},
        {"name":"example-types","revision":"2026-03-01","conformanceType":"import"},
        {"name":"example-common","revision":"2025-12-01","conformanceType":"import"}
    ]});
    let data = json!({"profileId":PROFILE,"modules":[{"name":SYSTEM,"revision":"2026-02-01"}],"includeDependencies":true});
    let setup = json!({"profileId":PROFILE,"inventory":inventory});
    models
        .operation("updateDeviceModels", setup.clone(), |_| {})
        .await
        .unwrap();
    let requested = std::cell::RefCell::new(Vec::new());
    let downloaded = models
        .download(
            data.clone(),
            inventory.clone(),
            |m| {
                requested
                    .borrow_mut()
                    .push(json!([m["name"], m["revision"], m["kind"]]));
                async move { Ok(schema(m["name"].as_str().unwrap()).to_owned()) }
            },
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(
        requested.into_inner(),
        [
            json!([SYSTEM, "2026-02-01", "module"]),
            json!(["example-system-part", "2026-02-01", "submodule"]),
            json!(["example-types", "2026-01-01", "module"]),
            json!(["example-common", "2025-12-01", "module"]),
        ]
    );
    assert_eq!(downloaded["persisted"], 4);
    assert_eq!(downloaded["profileId"], PROFILE);
    assert_eq!(downloaded["imported"]["summary"]["invalid"], 0);
    let names: Vec<_> = downloaded["imported"]["imported"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            SYSTEM,
            "example-system-part",
            "example-types",
            "example-common"
        ]
    );

    models
        .operation("clearWorkspace", data.clone(), |_| {})
        .await
        .unwrap();
    models
        .operation("updateDeviceModels", setup, |_| {})
        .await
        .unwrap();
    let partial = models
        .download(
            data.clone(),
            inventory.clone(),
            |m| async move {
                let name = m["name"].as_str().unwrap();
                if name == "example-types" {
                    Err(INITIAL_PASSWORD.into())
                } else {
                    Ok(schema(name).into())
                }
            },
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(partial["partial"], true);
    assert_eq!(partial["stoppedEarly"], true);
    assert_eq!(partial["downloaded"], 2);
    assert_eq!(partial["persisted"], 2);
    assert_eq!(partial["attempted"], 3);
    assert_eq!(
        partial["failed"][0]["code"],
        "NETCONF_INITIAL_PASSWORD_CHANGE_REQUIRED"
    );
    let failed = models
        .download(
            data.clone(),
            inventory.clone(),
            |_| async { Err(INITIAL_PASSWORD.into()) },
            |_| {},
        )
        .await
        .unwrap_err();
    assert!(failed.contains("设备要求先修改初始密码"), "{failed}");

    // Finish the outstanding get-schema after deletion. The old response may
    // neither repopulate the profile nor trigger another dependency fetch.
    let deleting = &models;
    let cancelled = models
        .download(
            data.clone(),
            inventory,
            |m| async move {
                assert_eq!(m["name"], SYSTEM);
                deleting
                    .operation(
                        "deleteProfileWorkspace",
                        json!({"profileId":PROFILE}),
                        |_| {},
                    )
                    .await
                    .unwrap();
                Ok(schema(SYSTEM).into())
            },
            |_| {},
        )
        .await
        .unwrap_err();
    assert!(cancelled.contains("下载已取消"), "{cancelled}");
    assert_eq!(
        models.operation("listModules", data, |_| {}).await.unwrap(),
        json!([])
    );
}

#[tokio::test]
async fn yang_app_integration() {
    let dir = tempfile::tempdir().unwrap();
    let yang = Yang::new(dir.path().into());
    let mut ids = HashSet::new();
    for id in ["router", " router ", "ROUTER", "router."] {
        let workspace = yang.perform("getWorkspace", json!({"profileId":id})).await;
        let workspace_id = workspace["data"]["workspaceId"].as_str().unwrap();
        let hash = workspace_id.strip_prefix("profile-").unwrap();
        assert_eq!(hash.len(), 64);
        assert!(hash.bytes().all(|c| c.is_ascii_hexdigit()));
        assert!(ids.insert(workspace_id.to_owned()));
    }
    for id in ["   ", "router\0alias"] {
        let response = yang.perform("getWorkspace", json!({"profileId":id})).await;
        assert_eq!(response["status"], "error");
        assert!(response["msg"].as_str().unwrap().contains("Profile ID"));
    }
    let data = json!({"profileId":"router"});
    let files = json!([
        schema("example-types"),
        schema("example-common"),
        "module broken {namespace 'urn:broken'; prefix b; leaf invalid {type missing;}}"
    ]);
    let imported = yang
        .perform("importFiles", json!({"profileId":"router","files":files}))
        .await;
    assert_eq!(imported["data"]["summary"]["imported"], 3);
    let compiled = yang.perform("compile", data.clone()).await;
    assert_eq!(compiled["data"]["success"], false);
    assert_eq!(compiled["data"]["partialSchema"], true);
    let restarted = Yang::new(dir.path().into());
    let metadata = restarted
        .perform(
            "getWorkspace",
            json!({"profileId":"router","restoreSchema":false}),
        )
        .await;
    assert_eq!(metadata["status"], "success");
    assert_eq!(metadata["data"]["compileId"], compiled["data"]["compileId"]);
    assert!(metadata["data"]["schemaTree"].is_null());
    let workspace = restarted.perform("getWorkspace", data.clone()).await;
    assert_eq!(workspace["data"]["summary"]["cacheHit"], true);
    assert_eq!(workspace["data"]["summary"]["failedFiles"], 1);
    assert_eq!(workspace["data"]["summary"]["compiledFiles"], 2);
    assert_eq!(workspace["data"]["schemaTree"]["partial"], true);
    for m in workspace["data"]["modules"].as_array().unwrap() {
        let status = if m["name"] == "broken" {
            "failed"
        } else {
            "compiled"
        };
        assert_eq!(m["compileStatus"], status);
    }
    let diagnostics = restarted.perform("getDiagnostics", data.clone()).await;
    assert_eq!(diagnostics["data"], compiled["data"]["diagnostics"]);
    assert!(diagnostics["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["severity"] == "error"));
    let cleared = restarted.perform("clearWorkspace", data).await;
    assert_eq!(cleared["data"]["compileId"], "");
    assert_eq!(cleared["data"]["modules"], json!([]));
}

#[tokio::test]
async fn yang_task_and_worker_client() {
    let dir = tempfile::tempdir().unwrap();
    let yang = Yang::new(dir.path().into());
    let mut events = yang.subscribe();
    let ok = yang
        .perform(
            "importFiles",
            json!({"profileId":PROFILE,"files":[schema("example-common")]}),
        )
        .await;
    assert_eq!(ok["status"], "success");
    let first = events.try_recv().unwrap();
    assert_eq!(first["type"], "yang:taskProgress");
    assert_eq!(first["data"]["action"], "import");
    assert_eq!(first["data"]["phase"], "importing");
    assert_eq!(first["data"]["profileId"], PROFILE);
    let id = first["data"]["taskId"].as_str().unwrap();
    assert!(!id.is_empty());
    let completed = events.try_recv().unwrap();
    assert_eq!(completed["data"]["taskId"], id);
    assert_eq!(completed["data"]["phase"], "completed");
    assert_eq!(completed["data"]["percent"], 100);
    assert_eq!(completed["data"]["result"]["success"], true);
    let failed = yang
        .perform("importFiles", json!({"profileId":PROFILE,"files":[]}))
        .await;
    assert_eq!(failed["status"], "error");
    let event = events.try_recv().unwrap();
    assert_ne!(event["data"]["taskId"], id);
    assert_eq!(event["data"]["phase"], "failed");
    assert_eq!(event["data"]["percent"], 100);
    assert_eq!(event["data"]["message"], failed["msg"]);
    assert!(events.is_empty());
    let listed = yang
        .perform("listModules", json!({"profileId":PROFILE}))
        .await;
    assert_eq!(listed["data"][0]["name"], "example-common");
}
