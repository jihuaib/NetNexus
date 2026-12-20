use base64::{engine::general_purpose::STANDARD, Engine};
use netnexus_grpc::registry::{CompileError, Registry};
use prost_reflect::DynamicMessage;
use serde_json::{json, Value};
use std::collections::BTreeMap;

const HUAWEI_IFM: &str = r#"syntax = "proto3";
package huawei_ifm;
message Ifm {
  message Interfaces {
    message Interface {
      string ifName = 1;
      uint32 ifIndex = 2;
      message IfDynamicInfo { string ifOperStatus = 1; }
      IfDynamicInfo ifDynamicInfo = 3;
    }
    repeated Interface interface = 1;
  }
  Interfaces interfaces = 1;
}
"#;
const IFACE: &str = "huawei_ifm.Ifm.Interfaces.Interface";
const SERVICE_ARGS: &str = "huawei_dialout.serviceArgs";
const TELEMETRY: &str = "telemetry.Telemetry";

fn names(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|s| s.to_string()).collect()
}

fn huawei() -> Registry {
    Registry::compile(
        &BTreeMap::from([("huawei-ifm.proto".into(), HUAWEI_IFM.into())]),
        &names(&[
            "huawei-grpc-dialout.proto",
            "huawei-telemetry.proto",
            "huawei-ifm.proto",
        ]),
        &[],
    )
    .unwrap()
}

fn huawei_rules() -> Value {
    json!([
        {"messageType":SERVICE_ARGS,"field":"data","targetType":TELEMETRY},
        {"messageType":SERVICE_ARGS,"field":"data_json","targetType":"@json"},
        {"messageType":"telemetry.TelemetryRowGPB","field":"content","targetType":"@proto_path"}
    ])
}

#[test]
fn all_bundled_services_and_method_descriptors() {
    let reg = Registry::compile(
        &BTreeMap::new(),
        &names(&[
            "huawei-grpc-dialout.proto",
            "huawei-telemetry.proto",
            "cisco-mdt-grpc-dialout.proto",
            "cisco-telemetry.proto",
            "h3c-grpc-dialout.proto",
            "h3c-grpc-dialout-v3.proto",
            "gnmi.proto",
        ]),
        &[],
    )
    .unwrap();
    let summary = reg.status(false);
    assert_eq!(
        summary["summary"],
        json!({"fileCount":8,"serviceCount":5,"methodCount":8,"messageCount":52,"enumCount":7})
    );
    assert!(summary.get("messages").is_none());
    for service in [
        "huawei_dialout.gRPCDataservice",
        "mdt_dialout.gRPCMdtDialout",
        "grpc_dialout.GRPCDialout",
        "grpc_dialout_v3.gRPCDialoutV3",
        "gnmi.gNMI",
    ] {
        assert!(
            reg.pool().get_service_by_name(service).is_some(),
            "{service}"
        );
    }
    let path = "/huawei_dialout.gRPCDataservice/dataPublish";
    let method = reg.method(path).unwrap();
    assert!(method.is_client_streaming() && method.is_server_streaming());
    let node = reg
        .tree_node("method:huawei_dialout.gRPCDataservice.dataPublish")
        .unwrap();
    assert_eq!(node["detail"]["kind"], "bidi-stream");
    assert_eq!(node["detail"]["path"], path);
    let field = reg
        .tree_node("field:huawei_dialout.serviceArgs#data")
        .unwrap();
    assert_eq!(field["detail"]["type"], "bytes");
    assert_eq!(field["detail"]["oneof"], "MessageData");
    let get = reg.method("gnmi.gNMI.Get").unwrap();
    assert!(!get.is_client_streaming() && !get.is_server_streaming());
    let subscribe = reg.method("/gnmi.gNMI/Subscribe").unwrap();
    assert!(subscribe.is_client_streaming() && subscribe.is_server_streaming());
    let untouched = reg.template("gnmi.GetRequest").unwrap();
    assert_eq!(untouched["path"], json!([]));
    assert_eq!(untouched["extension"], json!([]));
    assert!(untouched["prefix"].get("element").is_none());
    assert_eq!(untouched["type"], Value::Null);
    assert_eq!(untouched["encoding"], Value::Null);
    let bytes = reg.encode("gnmi.GetRequest", &untouched).unwrap();
    let request = DynamicMessage::decode(get.input(), &*bytes).unwrap();
    assert_eq!(request.fields().count(), 1);
    assert!(request.has_field_by_name("prefix"));
    let bytes = reg
        .encode(
            get.input().full_name(),
            &json!({"path":[{"elem":[{"name":"interfaces"}]}],"type":"STATE"}),
        )
        .unwrap();
    let reply = reg
        .decode("gnmi.GetRequest", &bytes, &json!([]), 64)
        .unwrap();
    assert_eq!(reply["value"]["type"], "STATE");
    assert_eq!(reply["value"]["path"][0]["elem"][0]["name"], "interfaces");
    assert_eq!(
        Registry::restore(&reg.snapshot()).unwrap().catalog(),
        reg.catalog()
    );
}

#[test]
fn telemetry_roundtrip_explicit_and_inferred_types() {
    let reg = huawei();
    assert_eq!(
        reg.resolve_proto_path("huawei-ifm:ifm/interfaces/interface")
            .unwrap()
            .full_name(),
        IFACE
    );
    let content = reg
        .encode(
            IFACE,
            &json!({"ifName":"GE0/0/1","ifIndex":"3","ifDynamicInfo":{"ifOperStatus":"up"}}),
        )
        .unwrap();
    let telemetry = reg.encode(TELEMETRY, &json!({
        "node_id_str":"router-1","sensor_path":"huawei-ifm:ifm/interfaces/interface",
        "proto_path":"huawei_ifm.Ifm.interfaces.interface","encoding":"Encoding_GPB",
        "msg_timestamp":"1700000000000","data_gpb":{"row":[{"timestamp":"1700000000000","content":STANDARD.encode(content)}]}
    })).unwrap();
    let bytes = reg
        .encode(
            SERVICE_ARGS,
            &json!({"ReqId":"9","data":format!("0x{}",hex::encode(telemetry))}),
        )
        .unwrap();
    for rules in [huawei_rules(), json!([])] {
        let result = reg.decode(SERVICE_ARGS, &bytes, &rules, 8).unwrap();
        assert_eq!(result["warnings"], json!([]));
        let value = &result["value"];
        assert_eq!(value["ReqId"], "9");
        assert_eq!(value["MessageData"], "data");
        assert_eq!(value["data"]["$type"], TELEMETRY);
        if rules == json!([]) {
            assert_eq!(value["data"]["$auto"], true);
        }
        let inner = &value["data"]["value"];
        assert_eq!(inner["msg_timestamp"], "1700000000000");
        assert_eq!(inner["encoding"], "Encoding_GPB");
        let row = &inner["data_gpb"]["row"][0]["content"];
        assert_eq!(row["$type"], IFACE);
        assert_eq!(
            row["value"],
            json!({"ifName":"GE0/0/1","ifIndex":3,"ifDynamicInfo":{"ifOperStatus":"up"}})
        );
    }
    let template = reg.template(TELEMETRY).unwrap();
    assert_eq!(template["encoding"], Value::Null);
    assert_eq!(template["msg_timestamp"], Value::Null);
    assert_eq!(template["data_gpb"]["row"], json!([]));
    let data = json!({"node_id_str":"router-1","rows":[1,2]});
    let args = reg
        .encode(
            SERVICE_ARGS,
            &json!({"ReqId":"10","data_json":data.to_string()}),
        )
        .unwrap();
    for rules in [huawei_rules(), json!([])] {
        let result = reg.decode(SERVICE_ARGS, &args, &rules, 8).unwrap();
        assert_eq!(result["value"]["data_json"], data);
    }
}

#[test]
fn missing_proto_path_and_opaque_contents() {
    let reg = huawei();
    let wire = reg
        .encode(
            TELEMETRY,
            &json!({
                "proto_path":"huawei_missing.Unknown.rows.row",
                "data_gpb":{"row":[{"timestamp":"1","content":[8,1]}]}
            }),
        )
        .unwrap();
    let result = reg.decode(TELEMETRY, &wire, &huawei_rules(), 8).unwrap();
    assert_eq!(result["warnings"].as_array().unwrap().len(), 1);
    assert!(result["warnings"][0]
        .as_str()
        .unwrap()
        .contains("proto_path"));
    assert_eq!(result["value"]["data_gpb"]["row"][0]["content"], "0801");
    let row = "telemetry.TelemetryRowGPB";
    let wire = reg
        .encode(row, &json!({"content":STANDARD.encode([255;10])}))
        .unwrap();
    assert_eq!(
        reg.decode(row, &wire, &json!([]), 8).unwrap()["value"]["content"],
        "ffffffffffffffff...(10 bytes)"
    );
}

#[test]
fn json_payloads_preserve_unrecognized_text() {
    let reg =
        Registry::compile(&BTreeMap::new(), &names(&["h3c-grpc-dialout.proto"]), &[]).unwrap();
    let name = "grpc_dialout.DialoutMsg";
    assert!(reg.encode(name, &json!({})).is_err());
    assert!(reg.decode(name, &[], &json!([]), 64).is_err());
    let data = json!({"HostName":"sw1","MaxSlotNum":2});
    let mut body = json!({
        "deviceMsg":{"producerName":"h3c","deviceName":"sw1","deviceModel":"S6520"},
        "sensorPath":"device/base","jsonData":data.to_string()
    });
    let wire = reg.encode(name, &body).unwrap();
    let value = reg.decode(name, &wire, &json!([]), 64).unwrap();
    assert_eq!(value["warnings"], json!([]));
    assert_eq!(value["value"]["sensorPath"], "device/base");
    assert_eq!(value["value"]["jsonData"], data);
    body["jsonData"] = json!("{not json");
    let wire = reg.encode(name, &body).unwrap();
    let value = reg.decode(name, &wire, &json!([]), 64).unwrap();
    assert_eq!(value["warnings"], json!([]));
    assert_eq!(value["value"]["jsonData"], "{not json");
    let explicit = json!([{"messageType":name,"field":"jsonData","targetType":"@json"}]);
    let value = reg.decode(name, &wire, &explicit, 64).unwrap();
    assert_eq!(value["warnings"].as_array().unwrap().len(), 1);
}

#[test]
fn imports_keep_virtual_paths_and_cached_tree_metadata() {
    let root = "protoFiles/subdir/api.proto";
    let dependency = "protoFiles/common/types.proto";
    let files = BTreeMap::from([
        (
            root.into(),
            r#"syntax = "proto3";
package lab.ifm;
import "common/types.proto";
message Ifm {
  message Interfaces {
    // Interface record
    message Interface {
      lab.common.Status status = 1;
      map<string, uint64> counters = 2;
      repeated bytes extra = 3;
    }
    repeated Interface interface = 1;
  }
  Interfaces interfaces = 1;
}"#
            .into(),
        ),
        (
            dependency.into(),
            r#"syntax = "proto3";
package lab.common;
enum Status { DOWN = 0; TESTING = 3; UP = 1; }
"#
            .into(),
        ),
    ]);
    let reg = Registry::compile(&files, &names(&[root, root]), &names(&["protoFiles"])).unwrap();
    let saved = Registry::restore(&reg.snapshot()).unwrap();
    assert_eq!(saved.catalog(), reg.catalog());
    assert_eq!(saved.status(true)["cacheHit"], true);
    assert_eq!(saved.catalog()["requestedFiles"], json!([root]));
    assert_eq!(saved.catalog()["includeDirs"], json!(["protoFiles"]));
    assert!(saved.catalog()["files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["path"] == dependency && f["builtin"] == false && f["requested"] == false));
    assert_eq!(saved.tree_children("")[0]["key"], "pkg:lab.common");
    assert_eq!(
        saved.tree_children("msg:lab.ifm.Ifm.Interfaces")[0]["kind"],
        "message"
    );
    assert_eq!(
        saved.tree_children("enum:lab.common.Status")[1]["title"],
        "TESTING"
    );
    let name = "lab.ifm.Ifm.Interfaces.Interface";
    let nested = saved.tree_node(name).unwrap();
    assert_eq!(
        nested["treePath"],
        json!([
            "pkg:lab.ifm",
            "msg:lab.ifm.Ifm",
            "msg:lab.ifm.Ifm.Interfaces"
        ])
    );
    assert_eq!(nested["detail"]["comment"], "Interface record");
    for (field, expected) in [
        ("status", "lab.common.Status"),
        ("counters", "map<string, uint64>"),
        ("extra", "repeated bytes"),
    ] {
        let node = saved.tree_node(&format!("field:{name}#{field}")).unwrap();
        assert_eq!(node["detail"]["typeText"], expected);
        assert_eq!(node["detail"]["message"], name);
    }
    let wire = saved.encode(name,&json!({"status":"UP","counters":{"rx":"18446744073709551615"},"extra":["0xabcd",[1,2,3]]})).unwrap();
    let decoded = saved.decode(name, &wire, &json!([]), 64).unwrap();
    assert_eq!(
        decoded["value"],
        json!({"status":"UP","counters":{"rx":"18446744073709551615"},"extra":["abcd","010203"]})
    );
    assert!(saved.tree_node("missing.Node").is_err());
    assert!(Registry::restore(&[]).is_err());
}

#[test]
fn requested_file_takes_precedence_over_builtin() {
    let root = "main.proto";
    let user_copy = "vendor/huawei-telemetry.proto";
    let mut files = BTreeMap::from([(
        root.into(),
        r#"syntax="proto3"; package m;
import "huawei-telemetry.proto";
message Wrap { telemetry.Telemetry t = 1; }"#
            .into(),
    )]);
    let fallback = Registry::compile(&files, &names(&[root]), &[]).unwrap();
    assert!(fallback
        .encode(TELEMETRY, &json!({"node_id_str":42}))
        .unwrap_err()
        .to_string()
        .contains("校验失败"));
    files.insert(
        user_copy.into(),
        r#"syntax="proto3"; package telemetry;
message Telemetry { string node_id_str = 1; uint32 custom_field = 2; }"#
            .into(),
    );
    let reg = Registry::compile(&files, &names(&[root, user_copy]), &[]).unwrap();
    assert!(reg.catalog()["files"]
        .as_array()
        .unwrap()
        .iter()
        .all(|f| f["builtin"] == false));
    assert!(reg
        .tree_node("field:telemetry.Telemetry#custom_field")
        .is_ok());
    assert_eq!(
        reg.pool()
            .get_file_by_name(root)
            .unwrap()
            .dependencies()
            .next()
            .unwrap()
            .name(),
        user_copy
    );
}

#[test]
fn compilation_errors_reference_source_and_never_open_host_paths() {
    assert!(Registry::compile(&BTreeMap::new(), &[], &[]).is_err());
    let file = "dir/broken.proto";
    let paths = names(&[file]);
    let error = Registry::compile(&BTreeMap::new(), &paths, &[]).unwrap_err();
    assert_eq!(error.downcast_ref::<CompileError>().unwrap().file, file);
    for (source, line) in [
        ("message Broken {\n  strin value = 1;\n}", 3),
        ("message Broken {\n  string value = ;\n}", 3),
        ("import \"/etc/passwd\";", 2),
        ("import \"../../outside.proto\";", 2),
    ] {
        let source = format!("syntax=\"proto3\";\n{source}\n");
        let error =
            Registry::compile(&BTreeMap::from([(file.into(), source)]), &paths, &[]).unwrap_err();
        let detail = error.downcast_ref::<CompileError>().unwrap();
        assert_eq!(detail.file, file);
        assert_eq!(detail.line, line, "{detail}");
        assert!(error.to_string().starts_with("broken.proto:"));
    }
    let sources = BTreeMap::from([
        (
            "a.proto".into(),
            r#"syntax="proto3"; import "b.proto";"#.into(),
        ),
        (
            "b.proto".into(),
            r#"syntax="proto3"; import "a.proto";"#.into(),
        ),
    ]);
    assert!(Registry::compile(&sources, &names(&["a.proto"]), &[]).is_err());
}

#[test]
fn recursive_templates_oneof_checks_and_google_well_known_types() {
    let file = "event.proto";
    let sources = BTreeMap::from([(
        file.into(),
        r#"syntax="proto3";
import "google/protobuf/timestamp.proto";
message Event {
  google.protobuf.Timestamp time = 1;
  Event next = 2;
  oneof body {
    bytes raw = 3;
    string text = 4;
  }
}"#
        .into(),
    )]);
    let reg = Registry::compile(&sources, &names(&[file]), &[]).unwrap();
    let template = reg.template("Event").unwrap();
    assert_eq!(template["next"], json!({}));
    assert!(template.get("raw").is_some() && template.get("text").is_none());
    assert!(reg
        .encode("Event", &json!({"raw":"0xa0","text":"test"}))
        .is_err());
    let wire = reg
        .encode(
            "Event",
            &json!({
                "time":{"seconds":"1712345678","nanos":100},"raw":STANDARD.encode(br#"{"ok":true}"#)
            }),
        )
        .unwrap();
    let value = reg.decode("Event", &wire, &Value::Null, 8).unwrap();
    assert_eq!(value["value"]["time"]["seconds"], "1712345678");
    assert_eq!(value["value"]["raw"], json!({"ok":true}));
    assert_eq!(value["value"]["body"], "raw");
}

#[test]
fn explicit_proto3_defaults_are_written_but_null_placeholders_are_omitted() {
    let file = "defaults.proto";
    let sources = BTreeMap::from([(
        file.into(),
        r#"syntax="proto3";
message Child { bool flag = 1; }
message Defaults {
  uint32 count = 1;
  string label = 2;
  Child child = 3;
  repeated uint32 values = 4;
  optional uint32 override = 5;
  oneof choice { bool enabled = 6; string name = 7; }
}"#
        .into(),
    )]);
    let reg = Registry::compile(&sources, &names(&[file]), &[]).unwrap();
    let before = reg.snapshot();
    let wire = reg
        .encode(
            "Defaults",
            &json!({
                "count":0, "label":"", "child":{"flag":false},
                "values":[0,2],"override":0,"enabled":false
            }),
        )
        .unwrap();
    assert_eq!(hex::encode(&wire), "080012001a0208002202000228003000");
    let decoded = reg.decode("Defaults", &wire, &json!([]), 64).unwrap();
    assert_eq!(decoded["value"]["choice"], "enabled");
    assert_eq!(decoded["value"]["child"], json!({"flag":false}));
    assert!(decoded["value"].get("_count").is_none());
    assert_eq!(before, reg.snapshot());
    assert!(reg
        .encode("Defaults", &json!({"count":null,"label":null}))
        .unwrap()
        .is_empty());
    let bundled = Registry::compile(&BTreeMap::new(), &names(&["gnmi.proto"]), &[]).unwrap();
    assert_eq!(
        bundled
            .encode("gnmi.GetRequest", &json!({"encoding":"JSON"}))
            .unwrap(),
        [40, 0]
    );
}

#[test]
fn electron_wire_samples_support_cisco_h3c_v3_and_gnmi() {
    let reg = Registry::compile(
        &BTreeMap::new(),
        &names(&[
            "huawei-telemetry.proto",
            "cisco-mdt-grpc-dialout.proto",
            "cisco-telemetry.proto",
            "h3c-grpc-dialout-v3.proto",
            "gnmi.proto",
        ]),
        &[],
    )
    .unwrap();
    let mdt = "mdt_dialout.MdtDialoutArgs";
    let cisco = "cisco_telemetry.Telemetry";
    let node_only = reg.encode(mdt, &json!({"data":"0x0a026331"})).unwrap();
    let inferred = reg.decode(mdt, &node_only, &Value::Null, 64).unwrap();
    assert_eq!(inferred["value"]["data"]["$type"], cisco);
    let rules = json!([
        {"messageType":mdt,"field":"data","targetType":cisco},
        {"messageType":"grpc_dialout_v3.DialoutV3Args","field":"data","targetType":"@json"},
        {"messageType":"gnmi.TypedValue","field":"json_val","targetType":"@json"}
    ]);

    // Captured from the Electron ProtoRegistry. In particular, preserve signed
    // request IDs and unsigned telemetry counter values outside JS safe range.
    let packet = hex::decode(concat!(
        "089dffffffffffffffff0112460a0263313224436973636f2d494f532d58522d",
        "706c6174666f726d3a706c6174666f726d2f7261636b7350f382f2f2a1375a13",
        "087b1204636f726540ffffffffffffffffff01"
    ))
    .unwrap();
    for mapping in [&rules, &Value::Null] {
        let report = reg.decode(mdt, &packet, mapping, 64).unwrap();
        assert_eq!(report["warnings"], json!([]));
        assert_eq!(report["value"]["ReqId"], "-99");
        assert_eq!(report["value"]["data"]["$type"], cisco);
        let row = &report["value"]["data"]["value"]["data_gpbkv"][0];
        assert_eq!(row["uint64_value"], "18446744073709551615");
        assert_eq!(row["value_by_type"], "uint64_value");
    }
    let telemetry = reg.encode(cisco,&json!({
        "node_id_str":"c1","encoding_path":"Cisco-IOS-XR-platform:platform/racks",
        "msg_timestamp":"1898884923763",
        "data_gpbkv":[{"timestamp":"123","name":"core","uint64_value":"18446744073709551615"}]
    })).unwrap();
    assert_eq!(
        reg.encode(
            mdt,
            &json!({"ReqId":"-99","data":STANDARD.encode(telemetry)})
        )
        .unwrap(),
        packet
    );
    for (name, field, wire, payload) in [
        (
            "grpc_dialout_v3.DialoutV3Args",
            "data",
            "0817120b7b226f6b223a747275657d200b",
            json!({"ok":true}),
        ),
        (
            "gnmi.TypedValue",
            "json_val",
            "52127b22636f6e74726f6c6c6572223a3132337d",
            json!({"controller":123}),
        ),
    ] {
        let report = reg
            .decode(name, &hex::decode(wire).unwrap(), &rules, 64)
            .unwrap();
        assert_eq!(report["value"][field], payload);
        assert_eq!(report["warnings"], json!([]));
    }
}
