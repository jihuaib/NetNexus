//! YANG registry and native compiler cases migrated from test/ci/yang_*.js.
//! All requests use the production worker API and an isolated data directory.
use netnexus_yang::Yang;
use netnexus_yang_native as native;
use serde_json::{json, Value};
use std::fs;
use tempfile::TempDir;

const PROFILE: &str = "same-ip-different-firmware";
const DEVICE: &str = r#"module worker-demo {
  yang-version 1.1;
  namespace "urn:worker:demo";
  prefix wd;
  revision 2026-07-18;
  container state { leaf name { type string; } }
}"#;
const INVALID: &str = r#"module invalid-device {
  namespace "urn:worker:invalid";
  prefix inv;
  leaf bad { type not-defined; }
}"#;

fn worker(dir: &TempDir) -> Yang {
    Yang::new(dir.path().into())
}

async fn call(yang: &Yang, op: &'static str, mut data: Value) -> Value {
    if data["profileId"].is_null() {
        data["profileId"] = json!(PROFILE);
    }
    let response = yang.perform(op, data).await;
    assert_eq!(response["status"], "success", "{op}: {response}");
    response["data"].clone()
}

async fn import(yang: &Yang, files: Value) -> Value {
    let count = files.as_array().unwrap().len();
    let data = call(yang, "importFiles", json!({"files":files})).await;
    assert_eq!(data["summary"]["imported"], count, "{}", data["failed"]);
    assert_eq!(data["summary"]["failed"], 0);
    data
}

async fn compile(yang: &Yang, data: Value) -> Value {
    let result = call(yang, "compile", data).await;
    assert_eq!(result["success"], true, "{}", result["diagnostics"]);
    assert_eq!(result["schemaAvailable"], true);
    assert_eq!(result["partialSchema"], false);
    assert_eq!(result["summary"]["failedFiles"], 0);
    result
}

#[tokio::test]
async fn yang_libyang_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let yang = worker(&dir);
    let source = r#"module vendor-bgp {
    namespace "urn:vendor:bgp";
    prefix bgp;
    import unavailable-types { prefix types; revision-date 2026-01-01; }
    include unavailable-submodule { revision-date 2026-01-02; }
    description "import fake { prefix nope; }" + ' // stays text';
    revision 2026-07-09 { description "first change"; }
    revision 2026-07-09 { description "another change on the same day"; }
    container bgp { leaf asn { type types:asn; } }
}"#;
    let part = r#"submodule unavailable-submodule {
        yang-version 1.1;
        belongs-to vendor-bgp { prefix bgp; }
        import unavailable-types { prefix types; }
        revision 2026-01-02;
        grouping extra { leaf asn { type types:asn; } }
    }"#;
    let result = import(
        &yang,
        json!([{"content":source,"expectedName":"vendor-bgp"},part]),
    )
    .await;
    assert_eq!(result["summary"]["invalid"], 0);
    let module = &result["imported"][0];
    assert_eq!(module["metadataEngine"], "libyang-v1");
    assert_eq!(module["status"], "downloaded");
    assert_eq!(module["compileStatus"], "pending");
    let meta = &module["metadata"];
    assert_eq!(meta["name"], "vendor-bgp");
    assert_eq!(meta["revision"], "2026-07-09");
    assert_eq!(
        meta["description"],
        "import fake { prefix nope; } // stays text"
    );
    assert_eq!(meta["imports"].as_array().unwrap().len(), 1);
    assert_eq!(meta["imports"][0]["name"], "unavailable-types");
    assert_eq!(meta["imports"][0]["revisionDate"], "2026-01-01");
    assert_eq!(meta["includes"][0]["name"], "unavailable-submodule");
    assert_eq!(meta["includes"][0]["revisionDate"], "2026-01-02");
    let warnings = module["diagnostics"].as_array().unwrap();
    assert!(warnings.iter().any(|d| d["severity"] == "warning"
        && d["message"]
            .as_str()
            .unwrap()
            .contains("Duplicate revision")));
    assert!(warnings.iter().all(|d| d["origin"] == "libyang-metadata"));
    let sub = &result["imported"][1]["metadata"];
    assert_eq!(sub["kind"], "submodule");
    assert_eq!(sub["belongsTo"], "vendor-bgp");
    assert_eq!(sub["belongsToPrefix"], "bgp");
    let invalid = import(
        &yang,
        json!([
            {"fileName":"broken.yang","source":"module broken { namespace 'urn:broken';"},
            "container root;"
        ]),
    )
    .await;
    assert_eq!(invalid["summary"]["invalid"], 2);
    for row in invalid["imported"].as_array().unwrap() {
        assert!(row["metadata"].is_null());
        assert!(row["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["severity"] == "error" && d["source"] == row["fileName"]));
    }
    let source_again = call(
        &worker(&dir),
        "getModuleSource",
        json!({"hash":module["hash"]}),
    )
    .await;
    assert_eq!(source_again["source"], source);
    assert_eq!(source_again["module"]["compileStatus"], "pending");
}

#[tokio::test]
async fn yang_registry_repository() {
    let dir = tempfile::tempdir().unwrap();
    let yang = worker(&dir);
    let source = r#"module lexical-demo {
  yang-version 1.1;
  namespace "urn:lexical://demo";
  prefix ld;
  // module commented-out { revision 1900-01-01; }
  /* import phantom { prefix p; } */
  import common-types { prefix ct; revision-date 2025-01-02; }
  include lexical-extra { revision-date 2026-07-18; }
  description "quoted // comment and { brace }" + ' concatenate safely';
  revision 2026-07-18;
  feature fast-mode;
  deviation "/ld:obsolete" { deviate not-supported; }
  container root { leaf name { type string; } }
}"#;
    let part = r#"submodule lexical-extra {
  yang-version 1.1;
  belongs-to lexical-demo { prefix ld; }
  revision 2026-07-18;
  notification extra-event { leaf detail { type string; } }
}"#;
    let imported = call(
        &yang,
        "importDirectory",
        json!({"files":[
            {"filePath":"lexical-demo.yang","content":source},
            {"filePath":"nested/lexical-extra.yang","content":part}
        ]}),
    )
    .await;
    for field in ["discovered", "imported"] {
        assert_eq!(imported["summary"][field], 2);
    }
    assert_eq!(imported["summary"]["failed"], 0);
    assert_eq!(
        imported["workspace"]["modules"].as_array().unwrap().len(),
        2
    );
    let entry = &imported["imported"][0];
    let metadata = &entry["metadata"];
    assert_eq!(metadata["kind"], "module");
    assert_eq!(metadata["name"], "lexical-demo");
    assert_eq!(metadata["yangVersion"], "1.1");
    assert_eq!(metadata["namespace"], "urn:lexical://demo");
    assert_eq!(metadata["revision"], "2026-07-18");
    assert_eq!(metadata["features"], json!(["fast-mode"]));
    assert_eq!(metadata["deviations"][0]["target"], "/ld:obsolete");
    assert_eq!(
        metadata["imports"],
        json!([{"kind":"import","name":"common-types","revisionDate":"2025-01-02",
        "prefix":"ct","description":null}])
    );
    assert_eq!(metadata["includes"][0]["name"], "lexical-extra");
    assert_eq!(
        metadata["description"],
        "quoted // comment and { brace } concatenate safely"
    );
    let hash = entry["hash"].as_str().unwrap();
    assert_eq!(hash.len(), 64);
    let file = dir
        .path()
        .join("yang")
        .join(imported["workspace"]["workspaceId"].as_str().unwrap())
        .join(format!("{hash}.yang"));
    assert_eq!(fs::read_to_string(&file).unwrap(), source);
    let downloaded = json!({
        "content":source, "expectedName":"lexical-demo",
        "revision":"2026-07-18", "filePath":"netconf://router-1/get-schema"
    });
    let duplicate = call(&yang, "importContents", json!({"contents":[downloaded]})).await;
    assert_eq!(duplicate["imported"][0]["deduplicated"], true);
    assert_eq!(duplicate["imported"][0]["hash"], hash);
    assert_eq!(duplicate["workspace"]["summary"]["moduleCount"], 2);
    assert!(duplicate["imported"][0]["origins"]
        .as_array()
        .unwrap()
        .contains(&downloaded["filePath"]));
    let isolated = call(
        &yang,
        "importContents",
        json!({"profileId":"router-two","contents":[downloaded]}),
    )
    .await;
    assert_eq!(isolated["imported"][0]["hash"], hash);
    assert_eq!(isolated["imported"][0]["deduplicated"], false);
    assert_ne!(
        isolated["workspace"]["workspaceId"],
        imported["workspace"]["workspaceId"]
    );
    let mismatch = call(
        &yang,
        "importContents",
        json!({"profileId":"bad","contents":[
        {"content":source,"expectedName":"wrong-name","revision":"1999-01-01"}]}),
    )
    .await;
    for code in ["MODULE_NAME_MISMATCH", "MODULE_REVISION_MISMATCH"] {
        assert!(mismatch["imported"][0]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == code));
    }
    let by_name = call(
        &yang,
        "getModuleSource",
        json!({"name":"lexical-demo","revision":"2026-07-18"}),
    )
    .await;
    assert_eq!(by_name["module"]["hash"], hash);
    assert_eq!(by_name["source"], source);
    assert_eq!(
        call(&yang, "clearWorkspace", json!({})).await["modules"],
        json!([])
    );
    assert!(!file.exists());
    assert_eq!(call(&yang, "listModules", json!({})).await, json!([]));
    let other = call(
        &yang,
        "getModuleSource",
        json!({"profileId":"router-two","hash":hash}),
    )
    .await;
    assert_eq!(other["source"], source);
}

#[tokio::test]
async fn yang_libyang_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let status = call(&worker(&dir), "getCompilerStatus", json!({})).await;
    assert_eq!(status, native::status());
    assert_eq!(status["available"], true);
    assert_eq!(status["required"], true);
    assert_eq!(status["engine"], "libyang");
    assert_eq!(status["source"], "bundled");
    assert_eq!(status["version"], "5.8.6");
    assert_eq!(status["schemaVersion"], "5.8.6");
    assert_eq!(status["schemaContractVersion"], 5);
    assert_eq!(status["buildMode"], "static");
    for cap in [
        "schemaValidation",
        "schemaExport",
        "coreSchemaExport",
        "yang10",
        "yang11",
        "dataValidation",
        "bundledModules",
    ] {
        assert_eq!(status["capabilities"][cap], true, "{cap}");
    }
    let path = dir.path().join("worker-demo.yang");
    fs::write(&path, DEVICE).unwrap();
    let compiled = native::compile(&[path], &[], &[], &[]).unwrap();
    assert_eq!(compiled["valid"], true);
    assert_eq!(compiled["source"], "libyang-effective");
}

#[test]
fn yang_schema_contract() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("demo.yang");
    fs::write(
        &path,
        r#"module demo {
        namespace "urn:demo"; prefix d;
        leaf mode {
            type enumeration {
                enum enable { value 0; description "Enable the feature."; }
                enum disable { value 1; }
            }
        }
    }"#,
    )
    .unwrap();
    let tree = native::compile(&[path], &[], &[], &[]).unwrap();
    assert_eq!(native::status()["schemaContractVersion"], 5);
    assert_eq!(tree["schemaVersion"], 3);
    assert_eq!(tree["authoritative"], true);
    assert_eq!(tree["source"], "libyang-effective");
    assert_eq!(tree["scope"], "core-effective-schema");
    assert_eq!(tree["rootId"], "yang-schema-root");
    assert_eq!(tree["nodeCount"], 2);
    assert_eq!(tree["childIndex"]["yang-schema-root"], tree["roots"]);
    let root = tree["roots"][0].as_str().unwrap();
    let module = &tree["nodes"][root];
    assert_eq!(module["keyword"], "module");
    assert_eq!(module["name"], "demo");
    assert_eq!(module["parentId"], "yang-schema-root");
    assert_eq!(module["childCount"], 1);
    let child = tree["childIndex"][root][0].as_str().unwrap();
    let leaf = &tree["nodes"][child];
    assert_eq!(leaf["name"], "mode");
    assert_eq!(leaf["parentId"], root);
    assert_eq!(leaf["keyword"], "leaf");
    assert_eq!(leaf["baseType"], "enumeration");
    assert_eq!(leaf["acceptsEmptyString"], false);
    assert_eq!(leaf["childCount"], 0);
    assert_eq!(tree["childIndex"][child], json!([]));
    assert_eq!(
        leaf["enumValues"][0],
        json!({"name":"enable","value":0,
        "description":"Enable the feature.","reference":null,"status":"current"})
    );
    assert_eq!(leaf["enumValues"][1]["name"], "disable");
    assert_eq!(leaf["enumValues"][1]["value"], 1);
}

#[tokio::test]
async fn yang_registry_worker() {
    let dir = tempfile::tempdir().unwrap();
    let yang = worker(&dir);
    let imported = import(&yang, json!([DEVICE])).await;
    let hash = &imported["imported"][0]["hash"];
    let result = compile(&yang, json!({})).await;
    assert_eq!(result["cacheHit"], false);
    let reopened = worker(&dir);
    let again = compile(&reopened, json!({})).await;
    assert_eq!(again["cacheHit"], true);
    assert_eq!(again["compileId"], result["compileId"]);
    let roots = call(
        &reopened,
        "getSchemaRoots",
        json!({"compileId":result["compileId"]}),
    )
    .await;
    assert_eq!(roots.as_array().unwrap().len(), 1);
    assert_eq!(roots[0]["keyword"], "module");
    assert_eq!(roots[0]["name"], "worker-demo");
    let children = call(
        &reopened,
        "getSchemaChildren",
        json!({"parentId":roots[0]["id"]}),
    )
    .await;
    assert_eq!(children[0]["keyword"], "container");
    assert_eq!(children[0]["name"], "state");
    assert_eq!(
        call(&reopened, "getModuleSource", json!({"hash":hash})).await["source"],
        DEVICE
    );
    assert_eq!(
        call(&reopened, "getDiagnostics", json!({})).await,
        json!([])
    );
    let replica = call(
        &reopened,
        "importFiles",
        json!({"profileId":"replica","files":[DEVICE]}),
    )
    .await;
    assert_eq!(replica["imported"][0]["hash"], *hash);
    assert_eq!(replica["imported"][0]["deduplicated"], false);
    assert_eq!(
        compile(&reopened, json!({"profileId":"replica"})).await["compileId"],
        result["compileId"]
    );
    assert_eq!(
        call(&reopened, "clearWorkspace", json!({})).await["modules"],
        json!([])
    );
    assert_eq!(call(&reopened, "listModules", json!({})).await, json!([]));
    assert_eq!(
        call(
            &reopened,
            "getModuleSource",
            json!({"profileId":"replica","hash":hash})
        )
        .await["source"],
        DEVICE
    );
    import(&reopened, json!([INVALID])).await;
    let failed = call(&reopened, "compile", json!({})).await;
    assert_eq!(failed["success"], false);
    assert_eq!(failed["schemaAvailable"], false);
    assert!(failed["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["severity"] == "error"));
}

#[tokio::test]
async fn yang_registry_compile() {
    let dir = tempfile::tempdir().unwrap();
    let yang = worker(&dir);
    let types = r#"module demo-types {yang-version 1.1; namespace "urn:demo:types"; prefix t;
      typedef label {type string;} }"#;
    let main = r#"module demo { yang-version 1.1; namespace "urn:demo"; prefix d;
      import demo-types {prefix t;} include demo-extra;
      reference "demo-module-reference";
      feature detail;
      container root { leaf hostname {type t:label; mandatory true;}
        leaf metric {if-feature detail; type uint32;} }
    }"#;
    let part = r#"submodule demo-extra {yang-version 1.1; belongs-to demo {prefix d;}
        notification ready { leaf id {type uint32;} } }"#;
    import(&yang, json!([main, types, part, DEVICE])).await;
    let mut events = yang.subscribe();
    let enabled = json!({"features":["demo:detail"]});
    let result = compile(&yang, enabled.clone()).await;
    assert_eq!(result["cacheHit"], false);
    assert_eq!(result["compiler"]["engine"], "libyang");
    assert_eq!(result["validation"]["authoritative"], true);
    assert_eq!(result["externalCompiler"]["succeeded"], true);
    assert_eq!(result["schemaTree"]["authoritative"], true);
    assert_eq!(result["schemaTree"]["source"], "libyang-effective");
    assert_eq!(result["schemaTree"]["scope"], "core-effective-schema");
    assert_eq!(result["summary"]["modules"], 3);
    assert_eq!(result["summary"]["submodules"], 1);
    assert_eq!(result["summary"]["compiledFiles"], 4);
    assert!(result["fileResults"]
        .as_array()
        .unwrap()
        .iter()
        .all(|file| file["status"] == "compiled"));
    let mut progress = Vec::new();
    while let Ok(frame) = events.try_recv() {
        assert_eq!(frame["type"], "yang:taskProgress");
        assert_eq!(frame["data"]["profileId"], PROFILE);
        assert_eq!(frame["data"]["action"], "compile");
        progress.push(frame["data"].clone());
    }
    for phase in ["runtime", "external", "schema"] {
        assert!(progress.iter().any(|p| p["phase"] == phase), "{phase}");
    }
    for phase in ["parsing", "file-result"] {
        assert_eq!(progress.iter().filter(|p| p["phase"] == phase).count(), 4);
    }
    let last = progress.last().unwrap();
    assert_eq!(last["phase"], "completed");
    assert_eq!(last["percent"], 100);
    assert_eq!(last["result"]["compileId"], result["compileId"]);
    let roots = call(&yang, "getSchemaRoots", json!({})).await;
    let roots = roots.as_array().unwrap();
    assert_eq!(roots.len(), 3);
    assert!(roots.iter().all(|r| r["keyword"] == "module"));
    let demo = roots.iter().find(|r| r["name"] == "demo").unwrap();
    assert_eq!(demo["reference"], "demo-module-reference");
    let children = call(&yang, "getSchemaChildren", json!({"parentId":demo["id"]})).await;
    let root = children
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "root")
        .unwrap();
    let leaves = call(&yang, "getSchemaChildren", json!({"parentId":root["id"]})).await;
    let leaves = leaves.as_array().unwrap();
    let hostname = leaves.iter().find(|n| n["name"] == "hostname").unwrap();
    assert_eq!(hostname["type"], "label");
    assert_eq!(hostname["baseType"], "string");
    assert_eq!(hostname["enumValues"], json!([]));
    assert_eq!(hostname["acceptsEmptyString"], true);
    assert_eq!(hostname["mandatory"], true);
    assert!(leaves.iter().any(|n| n["name"] == "metric"));
    assert_eq!(compile(&yang, enabled).await["cacheHit"], true);
    let disabled = compile(&yang, json!({"features":["demo:"]})).await;
    assert_ne!(disabled["compileId"], result["compileId"]);
    let leaves = call(&yang, "getSchemaChildren", json!({"parentId":root["id"]})).await;
    assert!(leaves
        .as_array()
        .unwrap()
        .iter()
        .all(|n| n["name"] != "metric"));
    let old = yang
        .perform(
            "getSchemaRoots",
            json!({"profileId":PROFILE,"compileId":result["compileId"]}),
        )
        .await;
    assert_eq!(old["status"], "error");
    import(&yang, json!([INVALID])).await;
    let partial = call(&yang, "compile", json!({"modules":["invalid-device"]})).await;
    assert_eq!(partial["success"], false);
    assert_eq!(partial["partialSchema"], true);
    assert_eq!(partial["schemaAvailable"], true);
    assert_eq!(partial["summary"]["failedFiles"], 1);
    assert_eq!(partial["summary"]["compiledFiles"], 4);
}

fn firmware(revision: &str, base: &str) -> (Value, Value) {
    let inventory = json!({"source":"rfc8525","contentId":format!("release-{revision}"),"modules":[
        {"name":"vendor-bgp","revision":revision,"namespace":"urn:vendor:bgp"},
        {"name":base,"revision":revision,"namespace":"urn:vendor:base","conformanceType":"import"},
        {"name":"common-types","revision":revision,"namespace":"urn:common:types","conformanceType":"import"}
    ]});
    let contents = json!([
        format!(
            "module common-types {{ namespace 'urn:common:types'; prefix ct; \
            revision {revision}; typedef label {{ type string; }} }}"
        ),
        format!(
            "module {base} {{ namespace 'urn:vendor:base'; prefix vb; \
            revision {revision}; typedef number {{ type uint32; }} }}"
        ),
        format!(
            "module vendor-bgp {{ namespace 'urn:vendor:bgp'; prefix bgp;
            import {base} {{ prefix vb; }} import common-types {{ prefix ct; }} revision {revision};
            container bgp {{ leaf asn {{ type vb:number; }} leaf label {{ type ct:label; }} }} }}"
        )
    ]);
    (inventory, contents)
}

#[tokio::test]
async fn yang_device_model_cache() {
    let dir = tempfile::tempdir().unwrap();
    let yang = worker(&dir);
    let (mut new, files) = firmware("2026-01-01", "new-basetype");
    let (old, old_files) = firmware("2021-01-01", "comware-basetype");
    let imported = import(&yang, files).await;
    let initial = call(&yang, "updateDeviceModels", json!({"inventory":new})).await;
    let first = compile(&yang, json!({"modules":["vendor-bgp"]})).await;
    assert_eq!(first["moduleHashes"].as_array().unwrap().len(), 3);
    assert!(first["schemaTree"]["nodeCount"].as_u64().unwrap() > 0);
    new["discoveredAt"] = json!("later");
    new["modules"].as_array_mut().unwrap().reverse();
    for inventory in [
        new,
        Value::Null,
        json!({"source":"rfc8525","modules":[]}),
        json!({"source":"hello","modules":old["modules"]}),
    ] {
        let update = call(&yang, "updateDeviceModels", json!({"inventory":inventory})).await;
        assert_eq!(update["fingerprint"], initial["fingerprint"]);
        assert_eq!(
            call(&yang, "getWorkspace", json!({})).await["compileId"],
            first["compileId"]
        );
    }
    call(&yang, "updateDeviceModels", json!({"inventory":old})).await;
    let workspace = call(&yang, "getWorkspace", json!({})).await;
    assert_eq!(workspace["deviceModelSet"]["schemaStale"], true);
    assert_eq!(workspace["compileId"], "");
    assert_eq!(workspace["summary"]["moduleCount"], 3);
    for m in imported["imported"].as_array().unwrap() {
        let source = call(&yang, "getModuleSource", json!({"hash":m["hash"]})).await;
        assert!(source["source"]
            .as_str()
            .unwrap()
            .contains("revision 2026-01-01"));
    }
    for op in ["getSchemaRoots", "validateRpc"] {
        let response = yang
            .perform(
                op,
                json!({"profileId":PROFILE,"compileId":first["compileId"],"rpc":"<rpc/>"}),
            )
            .await;
        assert_eq!(response["status"], "error");
    }
    let invalid = yang
        .perform(
            "compile",
            json!({"profileId":PROFILE,
        "modules":[{"name":"vendor-bgp","revision":"2026-01-01"}]}),
        )
        .await;
    assert_eq!(invalid["status"], "error");
    let yang = worker(&dir);
    let reopened = call(&yang, "getWorkspace", json!({})).await;
    assert_eq!(reopened["deviceModelSet"]["schemaStale"], true);
    assert!(reopened["schemaTree"].is_null());
    import(&yang, old_files).await;
    let version = compile(&yang, json!({})).await;
    let modules = version["modules"].as_array().unwrap();
    assert_eq!(modules.len(), 3);
    assert!(modules
        .iter()
        .all(|m| m["metadata"]["revision"] == "2021-01-01"));
    let restored = call(&worker(&dir), "getWorkspace", json!({})).await;
    assert_eq!(restored["deviceModelSet"]["schemaStale"], false);
    assert_eq!(restored["summary"]["moduleCount"], 6);
    assert_eq!(restored["success"], true);
    assert_eq!(restored["compileId"], version["compileId"]);
}

#[tokio::test]
async fn yang_workspace_dependency_versions() {
    let dir = tempfile::tempdir().unwrap();
    let yang = worker(&dir);
    let base = r#"module netnexus-workspace-base {
  yang-version 1.1;
  namespace "urn:netnexus:workspace:base";
  prefix wb;
  revision 2020-01-01;
  typedef interface-ref {
    type leafref { path "/wb:interfaces/wb:interface/wb:name"; }
  }
  container interfaces {
    list interface {
      key "name";
      leaf name { type string; }
      container workspace-only { leaf enabled { type boolean; } }
    }
  }
}"#;
    let primitive = r#"module netnexus-fallback-primitive {
  yang-version 1.1;
  namespace "urn:netnexus:fallback:primitive";
  prefix fp;
  revision 2026-01-01;
  typedef small-number { type uint8 { range "1..9"; } }
}"#;
    let shared = r#"module netnexus-fallback-shared {
  yang-version 1.1;
  namespace "urn:netnexus:fallback:shared";
  prefix fs;
  import netnexus-fallback-primitive { prefix fp; }
  import netnexus-workspace-base { prefix wb; }
  revision 2026-01-01;
  typedef small-number { type fp:small-number; }
  typedef interface-ref { type wb:interface-ref; }
}"#;
    let extension = r#"module netnexus-workspace-extension {
  yang-version 1.1;
  namespace "urn:netnexus:workspace:extension";
  prefix we;
  import netnexus-workspace-base { prefix wb; }
  import netnexus-fallback-shared { prefix fs; }
  revision 2026-01-01;
  augment "/wb:interfaces/wb:interface/wb:workspace-only" {
    leaf dependency-marker { type fs:small-number; }
    leaf selected-interface { type fs:interface-ref; }
  }
}"#;
    import(&yang, json!([base, primitive, shared, extension])).await;
    compile(&yang, json!({"force":true})).await;
    let mut nodes = call(&yang, "getSchemaRoots", json!({}))
        .await
        .as_array()
        .unwrap()
        .clone();
    let mut index = 0;
    while index < nodes.len() {
        let children = call(
            &yang,
            "getSchemaChildren",
            json!({"parentId":nodes[index]["id"]}),
        )
        .await;
        nodes.extend(children.as_array().unwrap().iter().cloned());
        index += 1;
    }
    for name in ["workspace-only", "selected-interface"] {
        assert!(nodes.iter().any(|n| n["name"] == name));
    }
    let marker = nodes
        .iter()
        .find(|n| n["name"] == "dependency-marker")
        .unwrap();
    assert_eq!(marker["baseType"], "uint8");
    for (value, valid) in [(7, true), (10, false)] {
        let xml = format!(
            r#"<rpc xmlns="urn:ietf:params:xml:ns:netconf:base:1.0" message-id="42">
            <edit-config><target><running/></target><config>
            <interfaces xmlns="urn:netnexus:workspace:base"><interface><name>eth0</name>
            <workspace-only><dependency-marker xmlns="urn:netnexus:workspace:extension">{value}</dependency-marker>
            </workspace-only></interface></interfaces></config></edit-config></rpc>"#
        );
        let result = call(&yang, "validateRpc", json!({"rpc":xml})).await;
        assert_eq!(result["valid"], valid, "{result}");
        assert_eq!(result["performed"], true);
    }
    for revision in ["2026-01-01", "2030-01-01"] {
        let locked = extension.replace(
            "import netnexus-workspace-base { prefix wb; }",
            &format!("import netnexus-workspace-base {{ prefix wb; revision-date {revision}; }}"),
        );
        let dir = tempfile::tempdir().unwrap();
        let yang = worker(&dir);
        import(&yang, json!([base, primitive, shared, locked])).await;
        let result = call(&yang, "compile", json!({"force":true})).await;
        assert_eq!(result["success"], false);
        assert!(result["fileResults"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["name"] == "netnexus-workspace-extension" && f["status"] == "failed"));
        assert!(result["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["message"]
                .as_str()
                .unwrap()
                .contains("netnexus-workspace-base")));
    }
}

#[tokio::test]
async fn yang_rpc_instance_validation() {
    let dir = tempfile::tempdir().unwrap();
    let yang = worker(&dir);
    let types = r#"module mock-types {
        yang-version 1.1; namespace "urn:mock:types"; prefix t;
        typedef name {type string {pattern '[a-zA-Z][a-zA-Z0-9-]*';}}
        typedef flag {type boolean;}
    }"#;
    let device = r#"module mock-device {
        yang-version 1.1;namespace "urn:netnexus:params:xml:ns:yang:mock-device"; prefix mock;
        import mock-types {prefix t;}
        container interfaces {
            list interface {key name; leaf name {type t:name;} leaf enabled {type boolean;}
              leaf active {type t:flag;} leaf mtu {type uint16 {range "576..9216";}}}
        }
        rpc reboot {input {leaf delay {type uint16;}}}
    }"#;
    import(&yang, json!([device, types])).await;
    let result = compile(&yang, json!({"force":true})).await;
    let validate = |xml: String| {
        call(
            &yang,
            "validateRpc",
            json!({"compileId":result["compileId"],"rpc":xml}),
        )
    };
    let xml = r#"<rpc xmlns="urn:ietf:params:xml:ns:netconf:base:1.0" message-id="validation-1"
 xmlns:nc="urn:ietf:params:xml:ns:netconf:base:1.0">
  <edit-config><target><running/></target>
  <config>
    <interfaces xmlns="urn:netnexus:params:xml:ns:yang:mock-device">
      <interface nc:operation="merge">
        <name>eth0</name>
        <enabled>wrong</enabled>
      </interface>
    </interfaces>
  </config></edit-config>
</rpc>"#;
    let invalid = validate(xml.into()).await;
    assert_eq!(invalid["valid"], false);
    assert_eq!(invalid["engine"], "libyang");
    assert_eq!(invalid["authoritative"], true);
    assert_eq!(invalid["performed"], true);
    assert_eq!(invalid["validationType"], "edit");
    assert_eq!(invalid["diagnostics"].as_array().unwrap().len(), 1);
    let diag = &invalid["diagnostics"][0];
    let message = diag["message"].as_str().unwrap();
    for text in ["boolean", "true", "false"] {
        assert!(message.contains(text), "{message}");
    }
    assert_eq!(diag["line"], 8);
    assert_eq!(diag["index"], xml.find("wrong").unwrap());
    assert_eq!(diag["length"], 5);
    for value in ["true", "false"] {
        assert_eq!(validate(xml.replace("wrong", value)).await["valid"], true);
    }
    for (rpc, reason) in [
        (xml.replace("wrong", "TRUE"), "boolean"),
        (xml.replace("enabled", "active"), "boolean"),
        (
            xml.replace("enabled", "mtu").replace("wrong", "100"),
            "range",
        ),
        (
            xml.replace("eth0", "1-invalid").replace("wrong", "true"),
            "pattern",
        ),
    ] {
        let response = validate(rpc).await;
        assert_eq!(response["valid"], false, "{reason}");
        assert!(
            response["diagnostics"][0]["rawMessage"]
                .as_str()
                .unwrap()
                .contains(reason),
            "{response}"
        );
    }
    let rpc = r#"<rpc xmlns="urn:ietf:params:xml:ns:netconf:base:1.0"
     xmlns:mock="urn:netnexus:params:xml:ns:yang:mock-device" message-id="validation-2">
  <mock:reboot>
    <mock:delay>invalid</mock:delay>
  </mock:reboot>
</rpc>"#;
    let response = validate(rpc.into()).await;
    assert_eq!(response["valid"], false);
    assert_eq!(response["validationType"], "rpc");
    assert_eq!(response["diagnostics"][0]["line"], 4);
    assert!(response["diagnostics"][0]["rawMessage"]
        .as_str()
        .unwrap()
        .contains("uint16"));
    let get = r#"<rpc xmlns="urn:ietf:params:xml:ns:netconf:base:1.0" message-id="validation-3"><get/></rpc>"#;
    let skipped = validate(get.into()).await;
    assert_eq!(skipped["valid"], true);
    assert_eq!(skipped["performed"], false);
    assert_eq!(skipped["skippedReason"], "no-yang-instance-data");
}
