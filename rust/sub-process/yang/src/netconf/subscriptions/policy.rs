//! Namespace-aware parsing of RPCs and publisher policy snapshots.
use super::*;

pub(super) fn field<'a, 'i>(node: Node<'a, 'i>, ns: &str, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| n.has_tag_name((ns, name)))
}

pub(super) fn leaf<'a, 'i>(node: Node<'a, 'i>, ns: &str, name: &str) -> Option<&'a str> {
    field(node, ns, name)?
        .text()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn invalid(msg: impl Into<String>) -> anyhow::Error {
    failure("NETCONF_INVALID_SUBSCRIPTION_RPC", msg, Value::Null)
}

fn filter(n: Node<'_, '_>) -> Value {
    let key = n.tag_name().name();
    let mut ns = json!({});
    for binding in n.namespaces() {
        if let Some(prefix) = binding.name().filter(|v| *v != "xml") {
            ns[prefix] = json!(binding.uri());
        }
    }
    if key.ends_with("name") || key.ends_with("ref") {
        json!({"type":"reference","name":n.text().unwrap_or_default().trim()})
    } else if key.contains("xpath") || n.attribute("type") == Some("xpath") {
        json!({"type":"xpath","select":n.attribute("select").or_else(||n.text()).unwrap_or_default().trim(),"namespaces":ns})
    } else {
        let source = n.document().input_text();
        let content: String = n.children().map(|child| &source[child.range()]).collect();
        if let Some(default) = n
            .default_namespace()
            .filter(|uri| !matches!(*uri, NOTIFICATION | SN | PUSH))
        {
            ns[""] = json!(default);
        }
        json!({"type":"subtree","content":content,"namespaces":ns,"empty":content.trim().is_empty()})
    }
}

fn identity(node: Node<'_, '_>, ns: &str, key: &str, p: &mut Value) -> Result<()> {
    let value = node.text().unwrap_or_default().trim();
    let (prefix, local) = value.split_once(':').unwrap_or(("", value));
    if !rpc::identifier(local) || (!prefix.is_empty() && !rpc::identifier(prefix)) {
        return Err(invalid("无效的 identityref"));
    }
    let namespaces = format!("{key}Namespaces");
    p[&namespaces] = json!({});
    p[key] = json!(local);
    if !prefix.is_empty() {
        let bound = node
            .lookup_namespace_uri(Some(prefix))
            .ok_or_else(|| invalid("identityref 未声明命名空间"))?;
        if bound != ns {
            let mapped = if matches!(prefix, "ds" | "yp" | "xml" | "xmlns") {
                key
            } else {
                prefix
            };
            p[key] = json!(format!("{mapped}:{local}"));
            p[&namespaces][mapped] = json!(bound);
        }
    }
    Ok(())
}

pub(super) fn legacy(node: Node<'_, '_>) -> Value {
    json!({"stream":text(node,"stream").unwrap_or("NETCONF"),"startTime":text(node,"startTime"),
        "stopTime":text(node,"stopTime"),"filter":child(node,"filter").map(filter)})
}

fn unsigned(node: Node<'_, '_>, max: u32) -> Result<Value> {
    let number = node
        .text()
        .unwrap_or_default()
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|n| *n <= max)
        .ok_or_else(|| invalid(format!("{} 超出数值范围", node.tag_name().name())))?;
    Ok(json!(number))
}

pub(super) fn modern(node: Node<'_, '_>, defaults: bool) -> Result<Value> {
    let stream = field(node, SN, "stream");
    let datastore = field(node, PUSH, "datastore");
    let periodic = field(node, PUSH, "periodic");
    let change = field(node, PUSH, "on-change");
    let stream_filters = [
        "stream-filter-name",
        "stream-xpath-filter",
        "stream-subtree-filter",
    ];
    let datastore_filters = [
        "selection-filter-ref",
        "datastore-xpath-filter",
        "datastore-subtree-filter",
    ];
    let mut filters = node.children().filter(|n| match n.tag_name().namespace() {
        Some(SN) => stream_filters.contains(&n.tag_name().name()),
        Some(PUSH) => datastore_filters.contains(&n.tag_name().name()),
        _ => false,
    });
    let selected = filters.next();
    let event = stream.is_some() || selected.is_some_and(|n| n.tag_name().namespace() == Some(SN));
    let push = datastore.is_some()
        || periodic.is_some()
        || change.is_some()
        || selected.is_some_and(|n| n.tag_name().namespace() == Some(PUSH));
    if event == push
        || (push && datastore.is_none())
        || (defaults && event && stream.is_none())
        || filters.next().is_some()
        || (periodic.is_some() && change.is_some())
    {
        return Err(invalid("订阅必须且只能指定一种标准目标和过滤条件"));
    }
    let mut p = json!({"targetType":if push{"datastore"}else{"stream"}});
    if let Some(store) = datastore {
        identity(store, DS, "datastore", &mut p)?;
    }
    if let Some(stream) = stream {
        p["stream"] = json!(stream.text().unwrap_or("NETCONF").trim());
    }
    if let Some(f) = selected {
        p["filter"] = filter(f);
    }
    if let Some(e) = field(node, SN, "encoding") {
        identity(e, SN, "encoding", &mut p)?;
    }
    for (tag, key) in [
        ("replay-start-time", "replayStartTime"),
        ("stop-time", "stopTime"),
    ] {
        if let Some(s) = leaf(node, SN, tag) {
            p[key] = json!(s);
        }
    }
    for (name, max) in [("dscp", 63), ("weighting", 255), ("dependency", u32::MAX)] {
        if let Some(n) = field(node, SN, name) {
            p[name] = unsigned(n, max)?;
        }
    }
    if let Some(n) = periodic {
        p["updateTrigger"] = json!("periodic");
        p["period"] = unsigned(
            field(n, PUSH, "period").ok_or_else(|| invalid("periodic 必须包含 period"))?,
            u32::MAX,
        )?;
        if p["period"] == 0 {
            return Err(invalid("period 必须大于 0"));
        }
        p["anchorTime"] = json!(leaf(n, PUSH, "anchor-time"));
    }
    if let Some(n) = change {
        p["updateTrigger"] = json!("on-change");
        if let Some(d) = field(n, PUSH, "dampening-period") {
            p["dampeningPeriod"] = unsigned(d, u32::MAX)?;
        }
        if let Some(sync) = field(n, PUSH, "sync-on-start") {
            p["syncOnStart"] = match sync.text().unwrap_or_default().trim() {
                "true" | "1" => json!(true),
                "false" | "0" => json!(false),
                _ => return Err(invalid("无效的 sync-on-start")),
            };
        }
        let excluded: Vec<_> = n
            .children()
            .filter(|v| v.has_tag_name((PUSH, "excluded-change")))
            .filter_map(|n| n.text())
            .map(str::trim)
            .collect();
        if !excluded.is_empty() {
            p["excludedChanges"] = json!(excluded);
        }
    }
    if defaults {
        for key in [
            "stream",
            "datastore",
            "filter",
            "updateTrigger",
            "period",
            "anchorTime",
            "dampeningPeriod",
            "syncOnStart",
            "encoding",
            "replayStartTime",
            "stopTime",
            "dscp",
            "weighting",
            "dependency",
        ] {
            if p.get(key).is_none() {
                p[key] = Value::Null;
            }
        }
        if p.get("excludedChanges").is_none() {
            p["excludedChanges"] = json!([]);
        }
        for key in ["datastoreNamespaces", "encodingNamespaces"] {
            if p.get(key).is_none() {
                p[key] = json!({});
            }
        }
    }
    Ok(p)
}

pub(super) fn verify(s: &State, op: &str, p: &Value, subscription: Option<&Value>) -> Result<()> {
    if op == "modify-subscription"
        && [
            "replayStartTime",
            "dscp",
            "weighting",
            "dependency",
            "encoding",
            "syncOnStart",
            "excludedChanges",
        ]
        .iter()
        .any(|key| p.get(*key).is_some())
    {
        return Err(failure(
            "NETCONF_SUBSCRIPTION_PARAMETER_IMMUTABLE",
            "订阅包含不可修改的参数",
            Value::Null,
        ));
    }
    let support = &s.info["capabilitySupport"];
    if p["targetType"] == "datastore" && support["yangPush"] != true {
        return Err(failure(
            "NETCONF_YANG_PUSH_NOT_SUPPORTED",
            "设备未声明 ietf-yang-push",
            Value::Null,
        ));
    }
    if op == "resync-subscription"
        && !subscription.is_some_and(|v| {
            v["state"] == "ACTIVE"
                && v["targetType"] == "datastore"
                && v["updateTrigger"] == "on-change"
        })
    {
        return Err(failure(
            "NETCONF_RESYNC_NOT_ALLOWED",
            "只能同步活动的 on-change 订阅",
            json!({"subscription":subscription}),
        ));
    }
    let encoding = string(p, "encoding");
    if !encoding.is_empty()
        && !encoding.contains(':')
        && !matches!(encoding, "encode-xml" | "encode-json")
    {
        return Err(failure(
            "NETCONF_SUBSCRIPTION_ENCODING_UNSUPPORTED",
            "设备不支持该编码",
            Value::Null,
        ));
    }
    for (feature, required) in [
        ("xpath", p["filter"]["type"] == "xpath"),
        ("subtree", p["filter"]["type"] == "subtree"),
        ("replay", !p["replayStartTime"].is_null()),
        ("dscp", !p["dscp"].is_null()),
        (
            "qos",
            !p["weighting"].is_null() || !p["dependency"].is_null(),
        ),
        ("encode-xml", encoding == "encode-xml"),
        ("encode-json", encoding == "encode-json"),
        (
            "on-change",
            p["updateTrigger"] == "on-change" || op == "resync-subscription",
        ),
    ] {
        let scope = if feature == "on-change" {
            "yangPushFeatures"
        } else {
            "subscribedNotificationFeatures"
        };
        if required
            && !support[scope]
                .as_array()
                .is_some_and(|v| v.iter().any(|f| f == feature))
        {
            return Err(failure(
                "NETCONF_SUBSCRIPTION_FEATURE_NOT_SUPPORTED",
                format!("设备未启用 {feature} feature"),
                json!({"feature":feature}),
            ));
        }
    }
    Ok(())
}
