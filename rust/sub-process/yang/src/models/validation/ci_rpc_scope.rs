//! Keep the original YANG sources and observe the inputs passed to the real
//! libyang validator while its isolated search directory still exists.
use super::*;
use std::fs;

const ORIGINAL: &str = include_str!("../../../../../../test/ci/yang_rpc_instance_validation.js");
const TARGET: &str = "netnexus-validation-scope-target";
const SHARED: &str = "netnexus-validation-scope-shared";
const TYPES: &str = "netnexus-validation-scope-types";
const DEVIATION: &str = "netnexus-validation-scope-target-deviation";
const NOISE: &str = "netnexus-validation-scope-noise";
const NOISE_DEVIATION: &str = "netnexus-validation-scope-noise-deviation";
const WRITABLE: &str = "netnexus-validation-scope-target:writable";
const NOISY: &str = "netnexus-validation-scope-noise:noisy";
const SCOPE: [(&str, &str); 6] = [
    ("SCOPE_TARGET", TARGET),
    ("SCOPE_SHARED", SHARED),
    ("SCOPE_TYPES", TYPES),
    ("SCOPE_TARGET_DEVIATION", DEVIATION),
    ("SCOPE_NOISE", NOISE),
    ("SCOPE_NOISE_DEVIATION", NOISE_DEVIATION),
];

fn import(directory: &Path, models: &[(&str, &str)]) -> Workspace {
    let files = models
        .iter()
        .map(|(fixture, name)| {
            let source = ORIGINAL
                .split_once(&format!("const {fixture} = `"))
                .unwrap()
                .1
                .split_once('`')
                .unwrap()
                .0;
            json!({"content":source, "expectedName":name, "revision":"2026-07-19", "source":"test"})
        })
        .collect::<Vec<_>>();
    let mut ws = Workspace::default();
    let result = ws.import(directory, "rpc", &files, &|_| {}).unwrap();
    assert_eq!(result["summary"]["imported"], files.len(), "{result}");
    assert_eq!(result["summary"]["invalid"], 0, "{result}");
    Workspace::load(directory).unwrap()
}

fn compile(ws: &mut Workspace, dir: &Path, features: &[&str], force: bool) -> Value {
    let (result, _) = ws
        .compile(dir, &json!({"force": force, "features": features}), &|_| {})
        .unwrap();
    assert_eq!(result["success"], true, "{}", result["diagnostics"]);
    *ws = Workspace::load(dir).unwrap();
    assert_eq!(ws.compilation["compileId"], result["compileId"]);
    result
}

fn edit(body: &str) -> String {
    format!(
        r#"<rpc xmlns="urn:ietf:params:xml:ns:netconf:base:1.0" message-id="validation-1">
  <edit-config>
    <target><running/></target>
    <config>
{body}
    </config>
  </edit-config>
</rpc>"#
    )
}

fn scoped(extra: &str) -> String {
    edit(&format!(
        r#"      <scoped-root xmlns="urn:netnexus:validation:scope:target">
        <count>7</count>
        {extra}
      </scoped-root>"#
    ))
}

fn check_inputs(ws: &Workspace, dir: &Path, xml: &str, expected: &[&str], flags: &[&str]) -> Value {
    let mut invoked = false;
    let result = ws
        .validate_rpc_with(
            dir,
            xml,
            |paths, search, features, deviations, kind, data| {
                invoked = true;
                assert_eq!(kind, "edit");
                assert_eq!(features, flags);
                assert!(deviations.is_empty());
                let files: Vec<_> = expected
                    .iter()
                    .map(|name| format!("{name}@2026-07-19.yang"))
                    .collect();
                let names: Vec<_> = paths
                    .iter()
                    .map(|path| {
                        assert!(path.is_absolute() && path.is_file());
                        path.file_name().unwrap().to_str().unwrap()
                    })
                    .collect();
                assert_eq!(names, files);
                assert_eq!(search.len(), 1);
                let visible: BTreeSet<_> = fs::read_dir(&search[0])
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .collect();
                assert_eq!(visible, paths.iter().cloned().collect());
                native::validate(paths, search, features, deviations, kind, data)
            },
        )
        .unwrap();
    assert!(invoked);
    assert_eq!(result["valid"], true, "{result}");
    let names: Vec<_> = items(&result["modules"])
        .iter()
        .map(|m| string(&m["name"]))
        .collect();
    assert_eq!(names, expected);
    result
}

#[test]
fn yang_rpc_referenced_imports() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("referenced-import-repository");
    let names = [
        ("CROSS_MODULE_IFM", "netnexus-validation-ifm"),
        ("CROSS_MODULE_ETHERNET", "netnexus-validation-ethernet"),
        ("CROSS_MODULE_IFM_TRUNK", "netnexus-validation-ifm-trunk"),
    ];
    let mut ws = import(&dir, &names);
    let result = compile(&mut ws, &dir, &[], true);
    for item in items(&result["diagnostics"]) {
        let message = string(&item["message"]).to_lowercase();
        assert!(
            !message.contains("unknown/non-implemented")
                && !message.contains("check skipped")
                && !message
                    .split_once("referenced module ")
                    .is_some_and(|(_, tail)| tail.contains(" is not implemented")),
            "{item}"
        );
    }
    let rpc = edit(
        r#"      <ifm xmlns="urn:netnexus:validation:ifm">
        <interfaces>
          <interface>
            <name>GE0/0/0</name>
            <ethernet xmlns="urn:netnexus:validation:ethernet">
              <main-interface><l2-attribute>true</l2-attribute></main-interface>
            </ethernet>
          </interface>
        </interfaces>
      </ifm>"#,
    );
    check_inputs(&ws, &dir, &rpc, &names.map(|(_, name)| name), &[]);
}

#[test]
fn yang_rpc_schema_scoping() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("rpc-scope-repository");
    let mut ws = import(&dir, &SCOPE);
    let result = compile(&mut ws, &dir, &[WRITABLE, NOISY], true);
    let inputs = items(&result["schemaCompiler"]["schemaInputs"]);
    assert_eq!(inputs.len(), 6);
    for input in inputs {
        // The worker transports hashes, not server filesystem paths.
        let hash = string(&input["hash"]);
        assert!(!hash.is_empty());
        let path = ws.modules[hash].source_path(&dir).unwrap();
        assert!(path.is_absolute() && path.is_file());
    }
    let active = [TARGET, SHARED, TYPES, DEVIATION];
    let valid = scoped("<featured>true</featured>");
    let checked = check_inputs(&ws, &dir, &valid, &active, &[WRITABLE]);
    assert_eq!(checked["modules"][3]["deviation"], true);
    let invalid = ws
        .validate_rpc(
            &dir,
            &scoped("<removed-by-device>must-fail</removed-by-device>"),
        )
        .unwrap();
    assert_eq!(invalid["valid"], false);
    let raw = string(&invalid["diagnostics"][0]["rawMessage"]).to_lowercase();
    assert!(
        ["not found", "unknown", "schema node"]
            .iter()
            .any(|s| raw.contains(s)),
        "{invalid}"
    );

    compile(&mut ws, &dir, &[NOISY], true);
    check_inputs(
        &ws,
        &dir,
        &scoped(""),
        &active,
        &["netnexus-validation-scope-target:"],
    );
    let disabled = ws.validate_rpc(&dir, &valid).unwrap();
    assert_eq!(disabled["valid"], false, "{disabled}");
    let augmented =
        scoped(r#"<featured xmlns="urn:netnexus:validation:scope:noise">true</featured>"#);
    let both = check_inputs(
        &ws,
        &dir,
        &augmented,
        &SCOPE.map(|(_, name)| name),
        &[NOISY],
    );
    assert_eq!(
        both["namespaces"],
        json!([
            "urn:netnexus:validation:scope:target",
            "urn:netnexus:validation:scope:noise"
        ])
    );
    let removed =
        scoped(r#"<removed xmlns="urn:netnexus:validation:scope:noise">must-fail</removed>"#);
    assert_eq!(ws.validate_rpc(&dir, &removed).unwrap()["valid"], false);
}

#[test]
fn yang_rpc_scope_survives_shared_cache() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("first");
    let mut first = import(&dir, &SCOPE);
    let initial = compile(&mut first, &dir, &[WRITABLE], true);
    let other_dir = root.path().join("second");
    let mut reversed = SCOPE;
    reversed.reverse();
    let mut second = import(&other_dir, &reversed);
    let cached = compile(&mut second, &other_dir, &[WRITABLE], false);
    assert_eq!(cached["cacheHit"], true);
    assert_eq!(cached["compileId"], initial["compileId"]);
    let rpc = scoped("<featured>true</featured>");
    check_inputs(
        &second,
        &other_dir,
        &rpc,
        &[DEVIATION, TYPES, SHARED, TARGET],
        &[WRITABLE],
    );
    check_inputs(
        &first,
        &dir,
        &rpc,
        &[TARGET, SHARED, TYPES, DEVIATION],
        &[WRITABLE],
    );
}

#[test]
fn yang_rpc_diagnostic_line_marker() {
    let xml = edit(
        r#"      <interfaces xmlns="urn:netnexus:params:xml:ns:yang:mock-device">
        <interface>
          <name>eth0</name>
          <enabled>wrong</enabled>
        </interface>
      </interfaces>"#,
    );
    let error = json!({"message":r#"Invalid boolean value "wrong". (/mock:interfaces/interface/enabled) (line: 8)"#});
    for rpc in [&xml, &xml.replace("eth0", "wrong")] {
        let d = diagnostic(rpc, &error, 1);
        assert_eq!(d["line"], 8);
        let start = d["index"].as_u64().unwrap() as usize;
        let length = d["length"].as_u64().unwrap() as usize;
        assert_eq!(&rpc[start..start + length], "wrong");
    }
}
