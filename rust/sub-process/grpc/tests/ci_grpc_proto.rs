//! Production compiler and project assertions from grpc_proto_{registry,project}.js.
//! The detailed telemetry examples are covered alongside these in registry.rs.
use netnexus_grpc::{
    registry::{builtin_source, Registry},
    workspace::{export_directory, Workspace},
};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, path::Path};

const IFM: &str = r#"syntax = "proto3";
package lab.ifm;
import "common/types.proto";
message Ifm {
  message Interfaces {
    message Interface {
      string ifName = 1;
      lab.common.Status status = 2;
    }
    repeated Interface interface = 1;
  }
  Interfaces interfaces = 1;
}
"#;
const COMMON: &str = r#"syntax = "proto3";
package lab.common;
enum Status { DOWN = 0; UP = 1; }
"#;
const DIALOUT: &str = "huawei-grpc-dialout.proto";
const TELEMETRY: &str = "huawei-telemetry.proto";
const METHOD: &str = "huawei_dialout.gRPCDataservice.dataPublish";
const IFACE: &str = "lab.ifm.Ifm.Interfaces.Interface";

fn values(rows: Value, field: &str) -> Value {
    Value::Array(
        rows.as_array()
            .unwrap()
            .iter()
            .map(|v| v[field].clone())
            .collect(),
    )
}

#[test]
fn grpc_proto_registry() {
    let paths = [
        DIALOUT,
        TELEMETRY,
        "cisco-mdt-grpc-dialout.proto",
        "cisco-telemetry.proto",
        "h3c-grpc-dialout.proto",
        "h3c-grpc-dialout-v3.proto",
        "gnmi.proto",
    ]
    .map(str::to_owned);
    for path in &paths {
        assert!(builtin_source(path).is_some(), "{path}");
    }
    let registry = Registry::compile(&BTreeMap::new(), &paths, &[]).unwrap();
    let dialout = registry
        .pool()
        .get_service_by_name("huawei_dialout.gRPCDataservice")
        .unwrap();
    assert_eq!(dialout.methods().count(), 1);
    assert_eq!(registry.method(METHOD).unwrap().full_name(), METHOD);
    let method = registry.tree_node("gnmi.gNMI.Get").unwrap();
    assert_eq!(method["detail"]["path"], "/gnmi.gNMI/Get");
    let request = registry.method("/gnmi.gNMI/Get").unwrap().input();
    let template = registry.template(request.full_name()).unwrap();
    let wire = registry.encode(request.full_name(), &template).unwrap();
    // The original inspects the encoded message with defaults disabled.
    let decoded = prost_reflect::DynamicMessage::decode(request, wire.as_slice()).unwrap();
    assert_eq!(
        serde_json::to_value(&decoded).unwrap(),
        json!({"prefix":{}})
    );
    for name in [
        "huawei_dialout.serviceArgs",
        "telemetry.Telemetry",
        "telemetry.TelemetryRowGPB",
        "grpc_dialout.DialoutMsg",
        "gnmi.GetRequest",
        "gnmi.SubscribeRequest",
    ] {
        assert!(
            registry.pool().get_message_by_name(name).is_some(),
            "{name}"
        );
    }
    let imported=Registry::compile(&BTreeMap::from([("importer.proto".into(),
        r#"syntax = "proto3"; import "huawei-telemetry.proto"; message Wrapper { telemetry.Telemetry inner = 1; }"#.into())]),
        &["importer.proto".into()],&[]).unwrap();
    assert!(imported.catalog()["files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["name"] == TELEMETRY && v["builtin"] == true));
    let err = imported
        .encode("telemetry.Telemetry", &json!({"node_id_str":42}))
        .unwrap_err();
    assert!(err.to_string().contains("校验失败"));
}

fn assert_catalog(registry: &Registry) {
    let roots = registry.tree_children("");
    assert!(roots
        .as_array()
        .unwrap()
        .iter()
        .all(|v| v["kind"] == "package" && v["isLeaf"] == false));
    assert_eq!(
        values(roots, "key"),
        json!([
            "pkg:huawei_dialout",
            "pkg:lab.common",
            "pkg:lab.ifm",
            "pkg:telemetry"
        ])
    );
    let children = registry.tree_children("pkg:huawei_dialout");
    assert_eq!(
        values(children.clone(), "key"),
        json!([
            "svc:huawei_dialout.gRPCDataservice",
            "msg:huawei_dialout.serviceArgs"
        ])
    );
    assert_eq!(values(children, "kind"), json!(["service", "message"]));
    let methods = registry.tree_children("svc:huawei_dialout.gRPCDataservice");
    assert_eq!(methods.as_array().unwrap().len(), 1);
    assert_eq!(methods[0]["methodKind"], "bidi-stream");
    assert_eq!(methods[0]["isLeaf"], true);
    assert_eq!(
        values(registry.tree_children("msg:lab.ifm.Ifm"), "key"),
        json!(["msg:lab.ifm.Ifm.Interfaces", "field:lab.ifm.Ifm#interfaces"])
    );
    let fields = registry.tree_children("msg:huawei_dialout.serviceArgs");
    let field = |name: &str| {
        fields
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["title"] == name)
            .unwrap()
    };
    assert_eq!(field("data")["oneof"], "MessageData");
    assert!(field("ReqId")["meta"].as_str().unwrap().contains("int64"));
    assert_eq!(
        values(registry.tree_children("enum:lab.common.Status"), "title"),
        json!(["DOWN", "UP"])
    );
    let node = registry.tree_node(IFACE).unwrap();
    assert_eq!(node["node"]["key"], format!("msg:{IFACE}"));
    assert_eq!(
        node["treePath"],
        json!([
            "pkg:lab.ifm",
            "msg:lab.ifm.Ifm",
            "msg:lab.ifm.Ifm.Interfaces"
        ])
    );
    assert_eq!(node["detail"]["fields"].as_array().unwrap().len(), 2);
    let status = registry
        .tree_node(&format!("field:{IFACE}#status"))
        .unwrap();
    assert_eq!(status["detail"]["typeText"], "lab.common.Status");
    assert_eq!(status["detail"]["resolvedKind"], "enum");
    let method = registry.tree_node(METHOD).unwrap();
    assert_eq!(method["node"]["kind"], "method");
    assert_eq!(
        method["detail"]["path"],
        "/huawei_dialout.gRPCDataservice/dataPublish"
    );
    assert!(registry
        .tree_node("nope.Missing")
        .unwrap_err()
        .to_string()
        .contains("节点不存在"));
    let input = json!({"interfaces":{"interface":[{"ifName":"GE0/0/1","status":"UP"}]}});
    let wire = registry.encode("lab.ifm.Ifm", &input).unwrap();
    let reply = registry
        .decode("lab.ifm.Ifm", &wire, &json!([]), 64)
        .unwrap();
    assert_eq!(reply["value"], input);
    assert_eq!(
        registry.template(IFACE).unwrap(),
        json!({"ifName":null,"status":null})
    );
}

#[test]
fn grpc_proto_project() {
    let dir = tempfile::tempdir().unwrap();
    let mut work = Workspace::open(dir.path()).unwrap();
    let project = json!({"name":"lab ifm/dialout"});
    let err = work.call("saveProtoProject", project.clone()).unwrap_err();
    assert!(err.to_string().contains("请先导入并编译"));
    let mut input = json!({"revision":0,"filePaths":[DIALOUT,TELEMETRY,"lab-ifm.proto"],"includeDirs":[],
        "files":{(DIALOUT):builtin_source(DIALOUT).unwrap(),(TELEMETRY):builtin_source(TELEMETRY).unwrap(),
                "lab-ifm.proto":IFM,"common/types.proto":COMMON}});
    let fresh = work.call("compileProtos", input.clone()).unwrap();
    assert_eq!(fresh["cacheHit"], false);
    let cache = dir.path().join("grpc/descriptors.bin");
    assert!(cache.is_file());
    drop(work);
    let mut work = Workspace::open(dir.path()).unwrap();
    let restored = work.call("getProtoConfig", json!({})).unwrap();
    assert_eq!(restored["cacheHit"], true);
    assert_eq!(restored["compiled"], true);
    assert!(restored.get("messages").is_none());
    assert!(restored["files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["name"] == "types.proto" && f["requested"] == false));
    assert_catalog(work.registry().unwrap());
    input["revision"] = fresh["revision"].clone();
    input["files"]["lab-ifm.proto"] = json!(format!("{IFM}\n// touched\n"));
    let changed = work.call("compileProtos", input.clone()).unwrap();
    assert_eq!(changed["cacheHit"], false);
    input["revision"] = changed["revision"].clone();
    input["force"] = json!(true);
    let forced = work.call("compileProtos", input).unwrap();
    assert_eq!(forced["cacheHit"], false);
    let saved = work.call("saveProtoProject", project.clone()).unwrap();
    let name = "lab ifm_dialout";
    assert_eq!(saved["project"]["name"], name);
    assert_eq!(saved["manifest"]["fileCount"], 4);
    assert!(saved["manifest"]["requestedFiles"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| !Path::new(p.as_str().unwrap()).is_absolute()));
    assert_eq!(
        saved["manifest"]["services"],
        json!(["huawei_dialout.gRPCDataservice"])
    );
    assert!(work
        .call("saveProtoProject", project)
        .unwrap_err()
        .to_string()
        .contains("工程名已存在"));
    let listed = work.call("listProtoProjects", json!({})).unwrap();
    assert_eq!(values(listed["projects"].clone(), "name"), json!([name]));
    let cleared = work
        .call("clearProtos", json!({"revision":forced["revision"]}))
        .unwrap();
    assert!(!cache.exists());
    drop(work);
    let mut work = Workspace::open(dir.path()).unwrap();
    let project = json!({"name":name,"revision":cleared["revision"]});
    let imported = work.call("importProtoProject", project.clone()).unwrap();
    assert_eq!(imported["status"]["compiled"], true);
    assert_eq!(imported["status"]["cacheHit"], true);
    assert!(imported["includeDirs"]
        .as_array()
        .unwrap()
        .contains(&json!("protos")));
    assert_catalog(work.registry().unwrap());
    assert!(work
        .registry()
        .unwrap()
        .pool()
        .get_message_by_name("telemetry.Telemetry")
        .is_some());
    let bundle = work.call("exportProtoProject", project.clone()).unwrap();
    let target = tempfile::tempdir().unwrap();
    export_directory(target.path(), bundle.clone()).unwrap();
    assert!(export_directory(target.path(), bundle.clone())
        .unwrap_err()
        .to_string()
        .contains("已存在"));
    let folder = target.path().join(name);
    for file in [
        "manifest.json",
        "protos/lab-ifm.proto",
        "protos/common/types.proto",
        "protos/huawei-telemetry.proto",
        "protos/huawei-grpc-dialout.proto",
    ] {
        assert_eq!(
            fs::read_to_string(folder.join(file)).unwrap(),
            bundle["files"][file]
        );
    }
    let other = tempfile::tempdir().unwrap();
    let mut external = Workspace::open(other.path()).unwrap();
    assert_eq!(
        external.call("listProtoProjects", json!({})).unwrap()["projects"],
        json!([])
    );
    let imported = external
        .call(
            "importProtoProject",
            json!({"revision":0,"files":bundle["files"]}),
        )
        .unwrap();
    assert_eq!(imported["project"]["name"], name);
    assert_catalog(external.registry().unwrap());
    assert_eq!(
        external
            .registry()
            .unwrap()
            .tree_node("lab.common.Status")
            .unwrap()["node"]["kind"],
        "enum"
    );
    let removed = work.call("removeProtoProject", project.clone()).unwrap();
    assert_eq!(removed["name"], name);
    assert_eq!(
        work.call("listProtoProjects", json!({})).unwrap()["projects"],
        json!([])
    );
    assert!(work
        .call(
            "importProtoProject",
            json!({"name":name,"revision":cleared["revision"].as_u64().unwrap()+1})
        )
        .is_err());
}
