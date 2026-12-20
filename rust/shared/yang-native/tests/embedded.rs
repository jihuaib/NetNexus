//! Exercises the production static library directly. No Node runtime, external
//! schema exporter or preinstalled libyang is required.
use netnexus_yang_native::{compile, metadata, status, validate};
use std::{fs, path::PathBuf, slice};

const DEVICE: &str = r#"module example {
  yang-version 1.1;
  namespace "urn:example";
  prefix ex;
  import common { prefix c; revision-date 2026-07-18; }
  include device-part;
  feature stats;
  leaf mtu { type c:mtu; }
  leaf packets { if-feature stats; config false; type uint64; }
  rpc restart { input { leaf delay { type uint16; mandatory true; } } }
}"#;

fn model() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("本地模型");
    fs::create_dir(&work).unwrap();
    fs::write(work.join("example.yang"), DEVICE).unwrap();
    (root, work)
}

#[test]
fn metadata_does_not_load_missing_dependencies() {
    assert_eq!(status()["version"], "5.8.6");
    assert_eq!(status()["schemaContractVersion"], 5);
    let (_root, dir) = model();
    let path = dir.join("example.yang");
    let data = metadata(&path).unwrap();
    assert_eq!(data["metadataVersion"], 1);
    assert_eq!(data["metadata"]["imports"][0]["revisionDate"], "2026-07-18");
    assert_eq!(data["metadata"]["includes"][0]["name"], "device-part");
    let invalid = compile(&[path], &[dir], &[], &[]).unwrap();
    assert_eq!(invalid["valid"], false);
    assert_eq!(invalid["diagnostics"][0]["severity"], "error");
}

#[test]
fn effective_tree_and_instance_validation_share_the_model_set() {
    let (_root, dir) = model();
    let part = dir.join("device-part.yang");
    fs::write(&part,r#"submodule device-part { yang-version 1.1; belongs-to example {prefix ex;} leaf hostname {type string;} }"#).unwrap();
    let data = metadata(&part).unwrap();
    assert_eq!(data["metadata"]["kind"], "submodule");
    fs::write(dir.join("common@2026-07-18.yang"),r#"module common { yang-version 1.1; namespace "urn:common"; prefix c; revision 2026-07-18; typedef mtu {type uint16 {range "576..9216";}} }"#).unwrap();
    let path = [dir.join("example.yang")];
    let search = slice::from_ref(&dir);
    for (feature, show_stats) in [("example:", false), ("example:stats", true)] {
        let result = compile(&path, search, &[feature.to_owned()], &[]).unwrap();
        assert_eq!(result["valid"], true, "{}", result["diagnostics"]);
        assert_eq!(result["schemaVersion"], 3);
        let nodes = result["nodes"].as_object().unwrap();
        assert!(nodes.values().any(|n| n["name"] == "hostname"));
        assert_eq!(nodes.values().any(|n| n["name"] == "packets"), show_stats);
    }
    for (kind, xml, valid) in [
        ("edit", r#"<mtu xmlns="urn:example">1500</mtu>"#, true),
        ("edit", r#"<mtu xmlns="urn:example">18700</mtu>"#, false),
        ("edit", r#"<packets xmlns="urn:example">4</packets>"#, false),
        (
            "rpc",
            r#"<restart xmlns="urn:example"><delay>20</delay></restart>"#,
            true,
        ),
        (
            "rpc",
            r#"<restart xmlns="urn:example"><delay>70000</delay></restart>"#,
            false,
        ),
        ("rpc", r#"<restart xmlns="urn:example"/>"#, false),
        (
            "nc-rpc",
            r#"<rpc xmlns="urn:ietf:params:xml:ns:netconf:base:1.0" message-id="1"><restart xmlns="urn:example"><delay>20</delay></restart></rpc>"#,
            true,
        ),
    ] {
        let data = validate(&path, search, &[], &[], kind, xml).unwrap();
        assert_eq!(data["valid"], valid, "{xml}: {data}");
        if !valid {
            assert_eq!(data["diagnostics"][0]["severity"], "error");
        }
    }
}

#[test]
fn embedded_subscriptions_and_workspace_revision() {
    let (_root, dir) = model();
    let interfaces = dir.join("ietf-interfaces@2018-01-09.yang");
    let body = include_str!("../../../../resources/libyang/iana/ietf-interfaces@2018-02-20.yang")
        .replace("revision 2018-02-20 {", "revision 2018-01-09 {");
    let (body, _) = body.rsplit_once('}').unwrap();
    fs::write(
        &interfaces,
        format!("{body} leaf custom-version {{ type string; }} }}"),
    )
    .unwrap();
    let ip = dir.join("ietf-ip@2018-02-22.yang");
    fs::write(
        &ip,
        include_str!("../../../../resources/libyang/iana/ietf-ip@2018-02-22.yang"),
    )
    .unwrap();
    let result = compile(&[interfaces, ip], slice::from_ref(&dir), &[], &[]).unwrap();
    assert_eq!(result["valid"], true, "{}", result["diagnostics"]);
    assert!(result["nodes"]
        .as_object()
        .unwrap()
        .values()
        .any(|n| n["name"] == "custom-version"));
    let push = dir.join("ietf-yang-push@2019-09-09.yang");
    fs::write(
        &push,
        include_str!("../../../../resources/libyang/iana/ietf-yang-push@2019-09-09.yang"),
    )
    .unwrap();
    let result = compile(&[push], &[dir], &[], &[]).unwrap();
    assert_eq!(result["valid"], true, "{}", result["diagnostics"]);
    assert!(result["nodes"]
        .as_object()
        .unwrap()
        .values()
        .any(|n| n["name"] == "push-update"));
}

#[test]
fn notices_cover_the_embedded_runtime() {
    let body = netnexus_yang_native::notices();
    for required in [
        "CESNET",
        "PCRE2",
        "IETF Trust",
        "ietf-yang-push@2019-09-09.yang",
    ] {
        assert!(body.contains(required), "missing {required}");
    }
    #[cfg(windows)]
    for required in ["PThreads4W", "Apache License", "Toni Ronkko"] {
        assert!(body.contains(required), "missing {required}");
    }
}
