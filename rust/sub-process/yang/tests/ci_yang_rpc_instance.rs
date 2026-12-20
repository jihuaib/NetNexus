//! The mock-device cases in test/ci/yang_rpc_instance_validation.js, run through the Rust worker.
use netnexus_yang::Yang;
use serde_json::{json, Value};

const MOCK_TYPES_YANG: &str =
    include_str!("../../../tools/netnexus-lab/yang/netnexus-mock-types@2026-07-18.yang");
const MOCK_DEVICE_YANG: &str =
    include_str!("../../../tools/netnexus-lab/yang/netnexus-mock-device@2026-07-18.yang");

async fn call(yang: &Yang, operation: &'static str, mut data: Value) -> Value {
    data["profileId"] = json!("rpc-validation");
    let mut response = yang.perform(operation, data).await;
    assert_eq!(response["status"], "success", "{operation}: {response}");
    response["data"].take()
}

fn edit_config(body: &str) -> String {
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

fn edit_interface(fields: &[&str], attributes: &str) -> String {
    let fields = fields.join("\n          ");
    edit_config(&format!(
        r#"      <interfaces xmlns="urn:netnexus:params:xml:ns:yang:mock-device"{attributes}>
        <interface>
          {fields}
        </interface>
      </interfaces>"#
    ))
}

fn model(content: &str, name: &str, revision: &str) -> Value {
    json!({"content":content, "expectedName":name, "revision":revision, "source":"test"})
}

#[tokio::test]
async fn yang_rpc_instance_validation_mock_device() {
    let dir = tempfile::tempdir().unwrap();
    let yang = Yang::new(dir.path().into());
    let typedef_boolean = include_str!("../../../../test/ci/yang_rpc_instance_validation.js")
        .split_once("const TYPEDEF_BOOLEAN_MODULE = `")
        .unwrap()
        .1
        .split_once('`')
        .unwrap()
        .0;
    call(
        &yang,
        "importFiles",
        json!({"files":[
            model(MOCK_TYPES_YANG, "netnexus-mock-types", "2026-07-18"),
            model(MOCK_DEVICE_YANG, "netnexus-mock-device", "2026-07-18"),
            model(typedef_boolean, "netnexus-validation-demo", "2026-07-19")
        ]}),
    )
    .await;
    let compiled = call(&yang, "compile", json!({"force":true})).await;
    assert_eq!(compiled["success"], true, "{}", compiled["diagnostics"]);
    let validate = |rpc: &str| {
        call(
            &yang,
            "validateRpc",
            json!({"compileId":compiled["compileId"],"rpc":rpc}),
        )
    };

    let enabled = |value: &str| {
        edit_interface(
            &["<name>eth0</name>", &format!("<enabled>{value}</enabled>")],
            "",
        )
    };
    let xml = enabled("wrong");
    let invalid = validate(&xml).await;
    assert_eq!(invalid["valid"], false);
    assert_eq!(invalid["engine"], "libyang");
    assert_eq!(invalid["authoritative"], true);
    assert_eq!(invalid["performed"], true);
    assert_eq!(invalid["validationType"], "edit");
    assert_eq!(invalid["diagnostics"].as_array().unwrap().len(), 1);
    let diagnostic = &invalid["diagnostics"][0];
    let message = diagnostic["message"].as_str().unwrap();
    assert!(
        message.lines().any(|line| line
            .split_once("boolean")
            .and_then(|(_, rest)| rest.split_once("true"))
            .is_some_and(|(_, rest)| rest.contains("false"))),
        "{message}"
    );
    assert_eq!(diagnostic["line"], 8);
    let index = diagnostic["index"].as_u64().unwrap() as usize;
    let length = diagnostic["length"].as_u64().unwrap() as usize;
    assert_eq!(&xml[index..index + length], "wrong");

    for value in ["true", "false"] {
        let result = validate(&enabled(value)).await;
        assert_eq!(result["valid"], true, "{}", result["diagnostics"]);
    }
    for rpc in [
        enabled("TRUE"),
        edit_config(
            r#"      <flags xmlns="urn:netnexus:validation:demo"><active>invalid</active></flags>"#,
        ),
        edit_interface(
            &["<name>eth0</name>", "<enabled>invalid</enabled>"],
            r#" nc:operation="merge""#,
        )
        .replacen(
            "<rpc ",
            r#"<rpc xmlns:nc="urn:ietf:params:xml:ns:netconf:base:1.0" "#,
            1,
        ),
    ] {
        let result = validate(&rpc).await;
        assert_eq!(result["valid"], false, "{rpc}");
        assert!(
            result["diagnostics"][0]["message"]
                .as_str()
                .unwrap()
                .contains("boolean"),
            "{result}"
        );
    }
    for (rpc, alternatives) in [
        (
            edit_interface(&["<name>eth0</name>", "<mtu>100</mtu>"], ""),
            &["mtu", "range", "uint16", "invalid value"][..],
        ),
        (
            edit_interface(&["<name>1-invalid</name>"], ""),
            &["pattern", "invalid value"][..],
        ),
    ] {
        let result = validate(&rpc).await;
        assert_eq!(result["valid"], false, "{rpc}");
        let raw = result["diagnostics"][0]["rawMessage"]
            .as_str()
            .unwrap()
            .to_lowercase();
        assert!(
            alternatives.iter().any(|text| raw.contains(text)),
            "{result}"
        );
    }

    let inherited_namespace = r#"<rpc xmlns="urn:ietf:params:xml:ns:netconf:base:1.0"
     xmlns:mock="urn:netnexus:params:xml:ns:yang:mock-device" message-id="validation-2">
  <mock:reboot>
    <mock:delay>invalid</mock:delay>
  </mock:reboot>
</rpc>"#;
    let custom = validate(inherited_namespace).await;
    assert_eq!(custom["valid"], false);
    assert_eq!(custom["validationType"], "rpc");
    assert_eq!(custom["diagnostics"][0]["line"], 4);
    assert!(custom["diagnostics"][0]["rawMessage"]
        .as_str()
        .unwrap()
        .contains("uint16"));

    let get = r#"<rpc xmlns="urn:ietf:params:xml:ns:netconf:base:1.0" message-id="validation-3"><get/></rpc>"#;
    let skipped = validate(get).await;
    assert_eq!(skipped["valid"], true);
    assert_eq!(skipped["performed"], false);
    assert_eq!(skipped["skippedReason"], "no-yang-instance-data");
}
