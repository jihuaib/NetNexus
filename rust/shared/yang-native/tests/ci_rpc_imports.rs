//! Native equivalent of configuring yanglint with one -i before the XML input.
//! The XPath reference must activate an imported module. A mere import of
//! another module must not activate it (the two -i / implement-all mode).
use netnexus_yang_native::validate;
use std::{fs, slice};

#[test]
fn yang_rpc_implements_referenced_imports_only() {
    let temp = tempfile::tempdir().unwrap();
    for name in ["referenced", "unrelated"] {
        fs::write(
            temp.path().join(format!("{name}.yang")),
            format!(
                r#"module {name} {{
                yang-version 1.1;
                namespace "urn:{name}";
                prefix m;
                leaf value {{ type boolean; }}
            }}"#
            ),
        )
        .unwrap();
    }
    let schema = temp.path().join("consumer.yang");
    fs::write(
        &schema,
        r#"module consumer {
        yang-version 1.1;
        namespace "urn:consumer";
        prefix c;
        import referenced { prefix r; }
        import unrelated { prefix u; }
        leaf setting {
            when "/r:value = 'true'";
            type string;
        }
    }"#,
    )
    .unwrap();

    // Only consumer is explicitly loaded. The other files are discoverable
    // in the same search directory when the schema context is created.
    for (name, expected) in [("referenced", true), ("unrelated", false)] {
        let xml = format!(r#"<value xmlns="urn:{name}">true</value>"#);
        let result = validate(
            slice::from_ref(&schema),
            &[temp.path().to_owned()],
            &[],
            &[],
            "edit",
            &xml,
        )
        .unwrap();
        assert_eq!(result["valid"], expected, "{name}: {result}");
        if !expected {
            assert!(
                result["diagnostics"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|d| d["severity"] == "error"
                        && d["message"].as_str().unwrap().contains("unrelated")),
                "{result}"
            );
        }
    }
}
