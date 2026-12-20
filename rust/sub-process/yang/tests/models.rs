use netnexus_yang::models::Models;
use serde_json::{json, Value};
use std::sync::Arc;

const BASE: &str = r#"module core-demo {
  yang-version 1.1;
  namespace "urn:nn:core";
  prefix c;
  include demo-part;
  revision 2025-02-01;
  feature statistics;
  container interfaces {
    leaf enabled { type boolean; }
    leaf mtu { type uint16 { range "576..9216"; }}
    leaf counter { if-feature statistics; type uint32; }
  }
  rpc reboot { input { leaf delay {type uint16;} } }
}"#;
const PART: &str = r#"submodule demo-part {
  yang-version 1.1;
  belongs-to core-demo {prefix c;}
  revision 2025-02-01;
  leaf description {type string;}
}"#;
const BROKEN: &str = r#"module broken-demo {
    namespace "urn:nn:broken"; prefix b;
    leaf invalid { type invalid-undefined-type; }
}"#;
const CONFLICT: &str = r#"module conflict {
    namespace "urn:nn:core"; prefix f;
    revision 2025-02-01;
    leaf collision { type string; }
}"#;

async fn call(models: &Arc<Models>, name: &str, mut request: Value) -> Value {
    request["profileId"] = json!("test/demo");
    models.operation(name, request, |_| {}).await.unwrap()
}

#[tokio::test]
async fn compile_lazy_tree_restore_and_rpc() {
    let temp = tempfile::tempdir().unwrap();
    let models = Arc::new(Models::new(temp.path().into()));
    let imported = call(
        &models,
        "importFiles",
        json!({"files":[{"filePath":"../test.yang","source":BASE},{"source":PART}]}),
    )
    .await;
    assert_eq!(imported["summary"]["imported"], 2, "{imported}");
    assert!(!temp.path().join("test.yang").exists());
    let result = call(
        &models,
        "compile",
        json!({"moduleIds":[{"name":"core-demo"}],"features":["core-demo:statistics"]}),
    )
    .await;
    assert_eq!(result["success"], true, "{result}");
    assert_eq!(result["summary"]["compiledFiles"], 2);
    let roots = call(&models, "getSchemaRoots", json!({})).await;
    let children = call(
        &models,
        "getSchemaChildren",
        json!({"parentId":roots[0]["id"]}),
    )
    .await;
    let root = children
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "interfaces")
        .unwrap();
    let leaves = call(&models, "getSchemaChildren", json!({"parentId":root["id"]})).await;
    assert!(leaves
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["name"] == "counter"));
    assert_eq!(
        call(&models, "getSchemaNode", json!({"nodeId":root["id"]})).await,
        *root
    );
    let xml = r#"<rpc xmlns="urn:ietf:params:xml:ns:netconf:base:1.0"
 xmlns:nc="urn:ietf:params:xml:ns:netconf:base:1.0" xmlns:c="urn:nn:core" message-id="42">
 <edit-config>
  <target><running/></target>
  <config>
   <c:interfaces nc:operation="merge">
    <c:enabled>wrong</c:enabled>
   </c:interfaces>
  </config>
 </edit-config>
</rpc>"#;
    let validation = call(&models, "validateRpc", json!({"rpc":xml})).await;
    assert_eq!(validation["valid"], false, "{validation}");
    let diag = &validation["diagnostics"][0];
    assert_eq!(diag["line"], 7, "{validation}");
    assert_eq!(diag["index"], xml.find("wrong").unwrap());
    assert_eq!(diag["length"], 5);
    let valid = call(
        &models,
        "validateRpc",
        json!({"rpc":xml.replace("wrong","true")}),
    )
    .await;
    assert_eq!(valid["valid"], true, "{valid}");
    let rpc = r#"<rpc xmlns="urn:ietf:params:xml:ns:netconf:base:1.0" xmlns:c="urn:nn:core"><c:reboot><c:delay>70000</c:delay></c:reboot></rpc>"#;
    let invalid = call(&models, "validateRpc", json!({"rpc":rpc})).await;
    assert_eq!(invalid["valid"], false, "{invalid}");
    let get = r#"<rpc xmlns="urn:ietf:params:xml:ns:netconf:base:1.0"><get/></rpc>"#;
    assert_eq!(
        call(&models, "validateRpc", json!({"rpc":get})).await["performed"],
        false
    );
    let models = Arc::new(Models::new(temp.path().into()));
    assert_eq!(call(&models, "getSchemaRoots", json!({})).await, roots);
    let restored = call(
        &models,
        "compile",
        json!({"modules":["core-demo"],"features":["core-demo:statistics"]}),
    )
    .await;
    assert_eq!(restored["cacheHit"], true, "{restored}");
    let disabled = call(&models, "compile", json!({"features":["core-demo:"]})).await;
    assert_eq!(disabled["success"], true);
    assert_ne!(disabled["compileId"], result["compileId"]);
    assert!(models
        .operation(
            "getSchemaNode",
            json!({"profileId":"test/demo","compileId":result["compileId"]}),
            |_| {}
        )
        .await
        .is_err());
}

#[tokio::test]
async fn failure_keeps_authoritative_tree_and_partial_retry_excludes_bad_files() {
    let temp = tempfile::tempdir().unwrap();
    let models = Arc::new(Models::new(temp.path().into()));
    call(&models, "importFiles", json!({"files":[BASE,PART]})).await;
    let baseline = call(&models, "compile", json!({})).await;
    assert_eq!(baseline["success"], true, "{baseline}");
    call(&models, "importFiles", json!({"files":[CONFLICT]})).await;
    let conflict = call(&models, "compile", json!({"modules":["conflict"]})).await;
    assert_eq!(conflict["schemaAvailable"], false, "{conflict}");
    let workspace = call(&models, "getWorkspace", json!({})).await;
    assert_eq!(workspace["schemaRetained"], true);
    assert_eq!(workspace["compileId"], baseline["compileId"]);
    call(&models, "importFiles", json!({"files":[BROKEN]})).await;
    let partial = call(&models, "compile", json!({"modules":["broken-demo"]})).await;
    assert_eq!(partial["success"], false, "{partial}");
    assert_eq!(partial["partialSchema"], true, "{partial}");
    assert_eq!(partial["summary"]["compiledFiles"], 2);
    assert_eq!(partial["summary"]["failedFiles"], 1);
    assert_eq!(
        call(&models, "getSchemaRoots", json!({})).await[0]["name"],
        "core-demo"
    );
    assert_eq!(
        call(&models, "compile", json!({"modules":["core-demo"]})).await["success"],
        true
    );
}

#[tokio::test]
async fn downloads_include_submodules_and_invalidate_on_device_change() {
    let temp = tempfile::tempdir().unwrap();
    let models = Arc::new(Models::new(temp.path().into()));
    let mut inventory = json!({"source":"rfc8525","contentId":"1","modules":[
        {"name":"core-demo","revision":"2025-02-01","namespace":"urn:nn:core","submodules":[{"name":"demo-part","revision":"2025-02-01"}]},
        {"name":"server-failure"}]});
    let request = json!({"profileId":"test/demo","includeDependencies":true});
    call(
        &models,
        "updateDeviceModels",
        json!({"inventory":inventory}),
    )
    .await;
    let result = models
        .download(
            request,
            inventory.clone(),
            |module| async move {
                match module["name"].as_str().unwrap() {
                    "core-demo" => Ok(BASE.to_owned()),
                    "demo-part" => Ok(PART.to_owned()),
                    _ => Err("get-schema unavailable".to_owned()),
                }
            },
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(result["partial"], true);
    assert_eq!(result["persisted"], 2, "{result}");
    let compiled = call(&models, "compile", json!({})).await;
    assert_eq!(compiled["success"], true, "{compiled}");
    inventory["contentId"] = json!("2");
    call(
        &models,
        "updateDeviceModels",
        json!({"inventory":inventory}),
    )
    .await;
    let workspace = call(&models, "getWorkspace", json!({})).await;
    assert_eq!(workspace["deviceModelSet"]["schemaStale"], true);
    assert_eq!(workspace["compileId"], "");
    assert_eq!(workspace["summary"]["moduleCount"], 2);
    assert_eq!(
        call(&models, "clearWorkspace", json!({})).await["summary"]["moduleCount"],
        0
    );
}

const DEVIATION: &str = r#"module demo-device {
    yang-version 1.1;
    namespace "urn:nn:device"; prefix d;
    import core-demo { prefix c; }
    revision 2025-03-01;
    deviation "/c:interfaces/c:mtu" { deviate not-supported; }
    leaf board-name { type string; }
}"#;

fn edit(leaf: &str) -> String {
    format!(
        r#"<rpc xmlns="urn:ietf:params:xml:ns:netconf:base:1.0">
    <edit-config><target><running/></target><config>
      <interfaces xmlns="urn:nn:core">{leaf}</interfaces>
    </config></edit-config></rpc>"#
    )
}

#[tokio::test]
async fn configured_deviations_and_features_survive_retries_validation_and_restore() {
    let temp = tempfile::tempdir().unwrap();
    let models = Arc::new(Models::new(temp.path().into()));
    call(
        &models,
        "importFiles",
        json!({"files":[BASE, PART, DEVIATION, BROKEN]}),
    )
    .await;
    let options = json!({"modules":["core-demo","broken-demo"],"features":[{"module":"core-demo","enabled":[]}],
        "deviations":[{"moduleName":"demo-device","revisionDate":"2025-03-01"}]});
    let result = call(&models, "compile", options.clone()).await;
    assert_eq!(result["partialSchema"], true, "{}", result["diagnostics"]);
    assert_eq!(result["schemaCompiler"]["features"], json!(["core-demo:"]));
    assert_eq!(result["summary"]["schemaModules"], 2);
    assert_eq!(result["summary"]["excludedModules"], 1);
    let roots = call(&models, "getSchemaRoots", json!({})).await;
    assert!(roots
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["name"] == "demo-device"));
    for leaf in ["<mtu>1500</mtu>", "<counter>10</counter>"] {
        let checked = call(&models, "validateRpc", json!({"rpc":edit(leaf)})).await;
        assert_eq!(checked["valid"], false, "{checked}");
        assert!(checked["modules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["name"] == "demo-device" && m["deviation"] == true));
    }
    let cached = call(&models, "compile", options.clone()).await;
    assert_eq!(cached["cacheHit"], true);
    assert_eq!(cached["summary"], result["summary"]);
    let id = result["compileId"].as_str().unwrap();
    let cache = temp.path().join("yang").join("cache");
    let file = cache.join(format!("compile-{id}.json"));
    let mut record: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    record["schemaCompiler"]["succeeded"] = json!(false);
    std::fs::write(file, serde_json::to_vec(&record).unwrap()).unwrap();
    assert_eq!(call(&models, "compile", options).await["cacheHit"], false);
    call(&models, "importFiles", json!({"files":[CONFLICT]})).await;
    std::fs::write(cache.join(format!("schema-{id}.json")), b"truncated").unwrap();
    let models = Arc::new(Models::new(temp.path().into()));
    let workspace = call(&models, "getWorkspace", json!({})).await;
    assert_eq!(workspace["compileId"], result["compileId"]);
    assert_eq!(
        workspace["schemaTree"]["roots"], roots,
        "{}",
        workspace["restoreError"]
    );
    assert_eq!(call(&models, "getSchemaRoots", json!({})).await, roots);
    let updated = call(
        &models,
        "compile",
        json!({"modules":["core-demo"],"features":["statistics","core-demo:statistics"]}),
    )
    .await;
    assert_eq!(updated["success"], true, "{}", updated["diagnostics"]);
    assert_eq!(
        updated["schemaCompiler"]["features"],
        json!(["core-demo:statistics"])
    );
    assert_eq!(
        call(
            &models,
            "validateRpc",
            json!({"rpc":edit("<counter>10</counter>")})
        )
        .await["valid"],
        true
    );
}

#[tokio::test]
async fn cache_shares_matching_inputs_without_granting_another_profile_access_to_the_tree() {
    let temp = tempfile::tempdir().unwrap();
    let models = Arc::new(Models::new(temp.path().into()));
    call(&models, "importFiles", json!({"files":[BASE,PART]})).await;
    let first = call(&models, "compile", json!({})).await;
    let query = json!({"profileId":"second","compileId":first["compileId"]});
    let roots = call(&models, "getSchemaRoots", query.clone()).await;
    assert!(models
        .operation("getSchemaRoots", query.clone(), |_| {})
        .await
        .is_err());
    models
        .operation(
            "importFiles",
            json!({"profileId":"second","files":[PART,BASE]}),
            |_| {},
        )
        .await
        .unwrap();
    assert!(models
        .operation("getSchemaRoots", query.clone(), |_| {})
        .await
        .is_err());
    let reused = models
        .operation("compile", json!({"profileId":"second"}), |_| {})
        .await
        .unwrap();
    assert_eq!(reused["cacheHit"], true);
    assert_eq!(reused["compileId"], first["compileId"]);
    call(&models, "clearWorkspace", json!({})).await;
    assert_eq!(
        models
            .operation("getSchemaRoots", query, |_| {})
            .await
            .unwrap(),
        roots
    );
}

#[tokio::test]
async fn rejected_host_paths_and_device_revision_matching() {
    let temp = tempfile::tempdir().unwrap();
    let models = Arc::new(Models::new(temp.path().into()));
    let file = temp.path().join("device.yang");
    std::fs::write(&file, DEVIATION).unwrap();
    let bad = call(&models, "importFiles", json!({"files":[{"filePath":file}]})).await;
    assert_eq!(bad["summary"]["imported"], 0);
    let old = BASE
        .replace("2025-02-01", "2021-02-01")
        .replace("9216", "9000");
    call(&models, "importFiles", json!({"files":[BASE,PART,old]})).await;
    let inventory = json!({"source":"rfc8525","contentId":"firmware-1","modules":[
        {"name":"core-demo","revision":"2021-02-01","namespace":"urn:nn:core",
        "submodules":[{"name":"demo-part","revision":"2025-02-01"}]}]});
    call(
        &models,
        "updateDeviceModels",
        json!({"inventory":inventory}),
    )
    .await;
    let compiled = call(&models, "compile", json!({"modules":["core-demo"]})).await;
    assert_eq!(compiled["success"], true, "{}", compiled["diagnostics"]);
    assert_eq!(compiled["summary"]["requested"], 2);
    let checked = call(
        &models,
        "validateRpc",
        json!({"rpc":edit("<mtu>9100</mtu>")}),
    )
    .await;
    assert_eq!(checked["valid"], false, "{checked}");
    let failed = call(
        &models,
        "compile",
        json!({"deviations":[{"filePath":file}],"searchPaths":[temp.path()]}),
    )
    .await;
    assert_eq!(failed["schemaAvailable"], false);
    assert!(failed["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "DEVIATION_NOT_FOUND"));
    assert_eq!(
        call(&models, "getWorkspace", json!({})).await["schemaRetained"],
        true
    );
    let cleared = call(&models, "clearWorkspace", json!({})).await;
    assert_eq!(cleared["deviceModelSet"]["contentId"], "firmware-1");
}

#[tokio::test]
async fn corrupt_submodule_cannot_reuse_cache_or_disable_unrelated_roots() {
    let temp = tempfile::tempdir().unwrap();
    let models = Arc::new(Models::new(temp.path().into()));
    let other =
        r#"module unrelated { namespace "urn:nn:unrelated"; prefix u; leaf count {type uint16;} }"#;
    let imported = call(&models, "importFiles", json!({"files":[BASE,PART,other]})).await;
    let first = call(&models, "compile", json!({})).await;
    assert_eq!(first["success"], true);
    let part = imported["imported"][1]["hash"].as_str().unwrap();
    let dir = imported["workspace"]["workspaceId"].as_str().unwrap();
    std::fs::write(
        temp.path()
            .join("yang")
            .join(dir)
            .join(format!("{part}.yang")),
        "changed",
    )
    .unwrap();
    let result = call(&models, "compile", json!({})).await;
    assert_eq!(result["cacheHit"], false);
    assert_eq!(result["partialSchema"], true, "{}", result["diagnostics"]);
    assert_eq!(result["summary"]["failedFiles"], 2);
    assert_eq!(result["summary"]["compiledFiles"], 1);
    assert!(result["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "SOURCE_READ_FAILED"));
    let roots = call(&models, "getSchemaRoots", json!({})).await;
    assert_eq!(roots.as_array().unwrap().len(), 1);
    assert_eq!(roots[0]["name"], "unrelated");
    call(&models, "importFiles", json!({"files":[PART]})).await;
    let recovered = call(&models, "compile", json!({})).await;
    assert_eq!(recovered["success"], true);
    assert_eq!(recovered["compileId"], first["compileId"]);
}

#[tokio::test]
async fn clearing_workspace_during_download_cancels_publication_and_password_change_stops_fetches()
{
    let temp = tempfile::tempdir().unwrap();
    let models = Arc::new(Models::new(temp.path().into()));
    let inventory = json!({"source":"rfc8525","modules":[{"name":"core-demo"},{"name":"expired"},{"name":"unattempted"}]});
    call(
        &models,
        "updateDeviceModels",
        json!({"inventory":inventory}),
    )
    .await;
    let request = json!({"profileId":"test/demo","includeDependencies":false});
    let result = models
        .download(
            request.clone(),
            inventory.clone(),
            |m| async move {
                match m["name"].as_str().unwrap() {
                    "core-demo" => Ok(BASE.to_string()),
                    "expired" => Err("NETCONF_INITIAL_PASSWORD_CHANGE_REQUIRED".to_string()),
                    _ => panic!("unexpected fetch {m}"),
                }
            },
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(result["stoppedEarly"], true);
    assert_eq!(result["persisted"], 1);
    assert_eq!(result["unattempted"], 1);
    let other = models.clone();
    let cancelled = models
        .download(
            json!({"profileId":"test/demo","includeDependencies":false,"modules":["core-demo"]}),
            inventory,
            move |_| {
                let other = other.clone();
                async move {
                    call(&other, "clearWorkspace", json!({})).await;
                    Ok(BASE.to_string())
                }
            },
            |_| {},
        )
        .await;
    assert!(cancelled.is_err());
    assert_eq!(call(&models, "listModules", json!({})).await, json!([]));
}
