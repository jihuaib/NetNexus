//! Exercise the same portable projects and source revisions used by both hosts.
use netnexus_grpc::workspace::{export_directory, Workspace};
use serde_json::{json, Value};
use std::fs;
use tempfile::tempdir;

fn source() -> Value {
    json!({"filePaths":["device/main.proto"], "includeDirs":["device"], "revision":0,"files":{
        "device/main.proto":r#"syntax = "proto3"; package example; import "types.proto"; service Device { rpc Read (Info) returns (Info); }"#,
        "device/types.proto":r#"syntax = "proto3"; package example; message Info { string name = 1; }"#
    }})
}

#[test]
fn cache_invalidation_and_transactional_compilation() {
    let tmp = tempdir().unwrap();
    let mut workspace = Workspace::open(tmp.path()).unwrap();
    let mut input = source();
    let state = workspace.call("compileProtos", input.clone()).unwrap();
    assert_eq!(state["revision"], 1);
    assert_eq!(state["cacheHit"], false);
    assert_eq!(state["summary"]["serviceCount"], 1);
    assert!(workspace.call("compileProtos", input.clone()).is_err());
    input["revision"] = json!(1);
    let hit = workspace.call("compileProtos", input.clone()).unwrap();
    assert_eq!(hit["cacheHit"], true);
    assert_eq!(hit["revision"], 1);
    input["force"] = json!(true);
    let fresh = workspace.call("compileProtos", input.clone()).unwrap();
    assert_eq!(fresh["revision"], 2);
    assert_eq!(fresh["cacheHit"], false);
    input["revision"] = json!(2);
    input["files"]["device/types.proto"] = json!("syntax = \"proto3\";\nmessage Broken {");
    assert!(workspace.call("compileProtos", input).is_err());
    let mut restore = Workspace::open(tmp.path()).unwrap();
    let restored = restore.call("getProtoConfig", Value::Null).unwrap();
    assert_eq!(restored["cacheHit"], true);
    assert_eq!(restored["revision"], 2);
    assert_eq!(state["services"], restored["services"]);
    fs::write(tmp.path().join("grpc/descriptors.bin"), b"incomplete").unwrap();
    let mut repair = Workspace::open(tmp.path()).unwrap();
    let restored = repair.call("getProtoConfig", Value::Null).unwrap();
    assert_eq!(restored["cacheHit"], false);
    assert_eq!(state["services"], restored["services"]);
    assert!(Workspace::stopped(tmp.path(), "clearProtos", json!({"revision":1})).is_err());
    let cleared = Workspace::stopped(tmp.path(), "clearProtos", json!({"revision":2})).unwrap();
    assert_eq!(cleared["revision"], 3);
    assert_eq!(cleared["filePaths"], json!([]));
    assert_eq!(cleared["runtimeRunning"], false);
    assert!(!tmp.path().join("grpc/descriptors.bin").exists());
}

#[test]
fn portable_projects_include_imports_and_reject_path_escapes() {
    let tmp = tempdir().unwrap();
    let mut workspace = Workspace::open(tmp.path()).unwrap();
    workspace.call("compileProtos", source()).unwrap();
    let project = json!({"name":"router"});
    let saved = workspace.call("saveProtoProject", project.clone()).unwrap();
    assert_eq!(saved["project"]["name"], "router");
    assert_eq!(saved["manifest"]["version"], 1);
    assert!(workspace.call("saveProtoProject", project.clone()).is_err());
    let result = workspace
        .call("exportProtoProject", project.clone())
        .unwrap();
    export_directory(tmp.path(), result.clone()).unwrap();
    assert!(export_directory(tmp.path(), result.clone()).is_err());
    assert!(tmp
        .path()
        .join("router/protos/device/types.proto")
        .is_file());
    let mut files = result["files"].clone();
    files["proto-cache.json"] = json!("invalid external cache");
    let second = tempdir().unwrap();
    let mut other = Workspace::open(second.path()).unwrap();
    let imported = other
        .call("importProtoProject", json!({"revision":0,"files":files}))
        .unwrap();
    assert_eq!(imported["status"]["cacheHit"], false);
    assert_eq!(imported["status"]["summary"]["serviceCount"], 1);
    let cached = other
        .call("importProtoProject", json!({"revision":1,"name":"router"}))
        .unwrap();
    assert_eq!(cached["status"]["cacheHit"], true);
    let zip = other
        .call(
            "exportProtoProject",
            json!({"name":"router","archive":true}),
        )
        .unwrap();
    assert!(zip["base64"].as_str().unwrap().starts_with("UEsD"));
    other.call("removeProtoProject", project.clone()).unwrap();
    assert!(other.call("exportProtoProject", project).is_err());
    files["../outside.proto"] = json!("bad");
    assert!(other
        .call("importProtoProject", json!({"revision":2,"files":files}))
        .is_err());
    assert!(export_directory(second.path(), json!({"name":"bad","files":files})).is_err());
    assert!(!second.path().join("outside.proto").exists());
    assert!(!second.path().join("bad").exists());
}
