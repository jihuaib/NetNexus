use super::*;

fn parse(source: &str, data: bool) -> RpcResult<Filter> {
    let doc = Document::parse(source).unwrap();
    let root = doc.root_element();
    let filter = if root.has_tag_name("rpc") {
        root.first_element_child().unwrap()
    } else {
        root
    };
    Filter::parse(filter, data)
}

#[test]
fn subtree_unions_match_content_and_retain_list_keys() {
    let xml = format!(
        r#"<interfaces xmlns="{MOCK}"><interface><name>e0</name><description>first</description><enabled>true</enabled><mtu>9000</mtu></interface><interface><name>e1</name><description>second</description><enabled>false</enabled><mtu>1500</mtu></interface></interfaces>"#
    );
    let selectors = r#"<filter><interfaces><interface><enabled>true</enabled><mtu/></interface></interfaces><interfaces><interface><name>e0</name><enabled/></interface></interfaces></filter>"#;
    let selected = parse(selectors, false).unwrap().apply(&xml).unwrap();
    assert_eq!(
        selected,
        format!(
            r#"<interfaces xmlns="{MOCK}"><interface><name>e0</name><enabled>true</enabled><mtu>9000</mtu></interface></interfaces>"#
        )
    );
    let test = |filter| parse(filter, false).unwrap().apply(&xml).unwrap();
    assert!(test("<filter/>").is_empty());
    assert!(test("<filter><interfaces xmlns='wrong'/></filter>").is_empty());
    assert!(test("<filter><interfaces><interface><name>e1</name><enabled>true</enabled></interface></interfaces></filter>").is_empty());
    let second =
        test("<filter><interfaces><interface><name>e1</name></interface></interfaces></filter>");
    assert!(second.contains("<description>second</description>"));
    assert!(!second.contains("<name>e0</name>"));
}

#[test]
fn absolute_xpath_uses_declared_prefixes_and_preserves_subscription_keys() {
    let request = format!(
        r#"<rpc xmlns="{SN}" xmlns:s="{SN}"><datastore-xpath-filter>/s:subscriptions/s:subscription/s:encoding</datastore-xpath-filter></rpc>"#
    );
    let filter = parse(&request, true).unwrap();
    let reparsed = Document::parse(&filter.state_xml).unwrap();
    assert_eq!(
        reparsed.root_element().lookup_namespace_uri(Some("s")),
        Some(SN)
    );
    let xml = format!(
        r#"<subscriptions xmlns="{SN}"><subscription><id>42</id><encoding>encode-xml</encoding><receiver>one</receiver></subscription></subscriptions>"#
    );
    assert_eq!(
        filter.apply(&xml).unwrap(),
        xml.replace("<receiver>one</receiver>", "")
    );
    let implicit=parse("<datastore-xpath-filter>/netnexus-mock-device:system/netnexus-mock-device:hostname</datastore-xpath-filter>",true).unwrap();
    let system = format!(
        r#"<system xmlns="{MOCK}"><hostname>edge</hostname><contact>ops</contact></system>"#
    );
    assert_eq!(
        implicit.apply(&system).unwrap(),
        system.replace("<contact>ops</contact>", "")
    );
    for expr in [
        "//s:system",
        "/s:system[1]",
        "/s:system/@hostname",
        "/system",
        "/undeclared:host",
        "/s:*",
    ] {
        let invalid =
            format!(r#"<datastore-xpath-filter xmlns:s="{MOCK}">{expr}</datastore-xpath-filter>"#);
        assert_eq!(parse(&invalid, true).unwrap_err().tag, "invalid-value");
    }
}

#[test]
fn stream_xpath_predicates_match_the_complete_notification() {
    let xml = format!(
        r#"<mock-event xmlns="{MOCK}"><message>a &amp; b</message><datastore-revision>9</datastore-revision></mock-event>"#
    );
    for expr in [
        "/d:mock-event[d:message='a &amp; b']",
        "//d:message[text()='a &amp; b']",
        "/*/d:datastore-revision[.='9']",
        "/d:*",
        "//*",
    ] {
        let source =
            format!(r#"<rpc xmlns:d="{MOCK}"><filter type="xpath" select="{expr}"/></rpc>"#);
        let filter = parse(&source, false).unwrap();
        assert_eq!(filter.apply(&xml).unwrap(), xml);
    }
    let miss = parse(
        "<stream-xpath-filter>//netnexus-mock-device:message[.='other']</stream-xpath-filter>",
        false,
    )
    .unwrap();
    assert!(miss.apply(&xml).unwrap().is_empty());
    assert_eq!(
        parse("<filter type='xpath'/>", false).unwrap_err().tag,
        "missing-attribute"
    );
    for expr in [
        "/netnexus-mock-device:mock-event",
        "relative",
        "/foo[1]",
        "/foo[.='a'][.='b']",
        "/foo|/bar",
    ] {
        let source = format!(r#"<filter type="xpath" select="{expr}"/>"#);
        assert_eq!(parse(&source, false).unwrap_err().tag, "invalid-value");
    }
}

#[test]
fn depth_limit_applies_before_compiling_selectors() {
    for depth in [MAX_NESTED_TAGS, MAX_NESTED_TAGS + 1] {
        let pattern = format!(
            "<filter>{}{}</filter>",
            "<a>".repeat(depth),
            "</a>".repeat(depth)
        );
        let path = format!(
            "<datastore-xpath-filter>{}</datastore-xpath-filter>",
            "/netnexus-mock-device:a".repeat(depth)
        );
        for source in [pattern, path] {
            let result = parse(&source, true);
            if depth == MAX_NESTED_TAGS {
                assert!(result.is_ok());
            } else {
                assert_eq!(result.unwrap_err().message, "Maximum nested tags exceeded");
            }
        }
    }
}

#[test]
fn edits_escape_keys_and_order_old_then_new_entries() {
    let make = |rows: &[(&str, &str)]| {
        let body = rows
            .iter()
            .map(|(key, mtu)| format!("<interface><name>{key}</name><mtu>{mtu}</mtu></interface>"))
            .collect::<String>();
        format!(r#"<interfaces xmlns="{MOCK}">{body}</interfaces>"#)
    };
    let before = make(&[("端口 1/2", "1500"), ("remove", "1500")]);
    let after = make(&[("added", "1500"), ("端口 1/2", "9000")]);
    let same = make(&[("remove", "1500"), ("端口 1/2", "1500")]);
    assert!(diff(&before, &same).is_empty());
    let changes = diff(&before, &after);
    assert_eq!(
        changes.iter().map(|c| c.operation).collect::<Vec<_>>(),
        ["replace", "delete", "create"]
    );
    let serialized = edits(&changes);
    assert!(serialized.contains(r#"<target>/netnexus-mock-device:interfaces/interface=%E7%AB%AF%E5%8F%A3%201%2F2/mtu</target>"#));
    assert!(serialized.contains(&format!(r#"<value><mtu xmlns="{MOCK}">9000</mtu></value>"#)));
    assert!(serialized.contains("interface=remove</target></edit><edit><edit-id>edit-3"));
    assert!(serialized.contains(&format!(
        r#"<value><interface xmlns="{MOCK}"><name>added</name>"#
    )));
}
