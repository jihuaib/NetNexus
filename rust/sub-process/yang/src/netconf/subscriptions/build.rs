//! Structured subscription requests pass through the same XML classifier and
//! feature checks as handwritten RPCs before being put on the wire.
use super::*;
use rpc::{element, identifier, namespaces};

fn first<'a>(v: &'a Value, keys: &[&str]) -> &'a Value {
    keys.iter()
        .map(|k| &v[*k])
        .find(|item| !item.is_null() && **item != "")
        .unwrap_or(&Value::Null)
}

fn filter(f: &Value, push: bool) -> Result<String> {
    if f.is_null() {
        return Ok(String::new());
    }
    let (reference, xpath, subtree) = if push {
        (
            "selection-filter-ref",
            "datastore-xpath-filter",
            "datastore-subtree-filter",
        )
    } else {
        (
            "stream-filter-name",
            "stream-xpath-filter",
            "stream-subtree-filter",
        )
    };
    let kind = string(f, "type");
    let name = match kind {
        "reference" => reference,
        "xpath" => xpath,
        "subtree" | "" => subtree,
        _ => bail!("无效的订阅 filter 类型"),
    };
    let mut attrs = namespaces(&f["namespaces"])?;
    let mut prefix = if push {
        "yp:".to_owned()
    } else {
        String::new()
    };
    let ns = if push { PUSH } else { SN };
    let bound = &f["namespaces"][prefix.trim_end_matches(':')];
    if !bound.is_null() && bound != ns {
        let mut n = 1;
        while !f["namespaces"][format!("filter{n}")].is_null() {
            n += 1;
        }
        prefix = format!("filter{n}:");
        attrs += &format!(r#" xmlns:filter{n}="{ns}""#);
    }
    let name = format!("{prefix}{name}");
    let value = match kind {
        "reference" => escape(&scalar(first(f, &["name", "value"]))),
        "xpath" => escape(&scalar(first(f, &["select", "expression", "value"]))),
        _ => f
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| scalar(first(f, &["xml", "content"]))),
    };
    ensure!(
        !value.trim().is_empty() || (name.ends_with("subtree-filter") && f["empty"] == true),
        "filter 内容不能为空"
    );
    Ok(format!("<{name}{attrs}>{value}</{name}>"))
}

fn identity(v: &Value, key: &str) -> Result<String> {
    let datastore = key == "datastore";
    let name = if datastore {
        "yp:datastore"
    } else {
        "encoding"
    };
    let value = if datastore && string(v, key).is_empty() {
        "operational"
    } else {
        string(v, key)
    };
    let (prefix, local) = value.split_once(':').unwrap_or(("", value));
    ensure!(
        identifier(local) && (prefix.is_empty() || identifier(prefix)),
        "无效的 {key} identityref"
    );
    let ns = string(&v[format!("{key}Namespaces")], prefix);
    let standard = if datastore { DS } else { SN };
    let conventional = if datastore {
        matches!(prefix, "ds" | "ietf-datastores")
    } else {
        matches!(prefix, "sn" | "ietf-subscribed-notifications")
    };
    if prefix.is_empty() || ns == standard || (conventional && ns.is_empty()) {
        ensure!(
            datastore || matches!(local, "encode-xml" | "encode-json"),
            "不支持的订阅编码"
        );
        let mapped = if datastore { "ds:" } else { "" };
        Ok(format!("<{name}>{mapped}{local}</{name}>"))
    } else {
        ensure!(!ns.is_empty(), "未定义 {key} 前缀 {prefix}");
        let safe = if matches!(prefix, "ds" | "yp" | "xml" | "xmlns") {
            key
        } else {
            prefix
        };
        Ok(format!(
            r#"<{name} xmlns:{safe}="{}">{safe}:{local}</{name}>"#,
            escape(ns)
        ))
    }
}

fn update(v: &Value) -> Result<String> {
    let trigger = scalar(first(v, &["updateTrigger", "trigger", "mode"]));
    let mut xml = String::new();
    let periodic = !first(v, &["period", "anchorTime"]).is_null();
    let change = !first(
        v,
        &[
            "dampeningPeriod",
            "syncOnStart",
            "excludedChanges",
            "excludedChange",
        ],
    )
    .is_null();
    match trigger.as_str() {
        "" | "unchanged" => ensure!(!periodic && !change, "缺少 updateTrigger"),
        "periodic" => {
            ensure!(!change, "periodic 不支持 on-change 参数");
            let period = scalar(&v["period"]).parse::<u32>()?;
            ensure!(period != 0, "period 必须为正数");
            xml = format!(
                "<yp:periodic><yp:period>{period}</yp:period>{}</yp:periodic>",
                element("yp:anchor-time", &v["anchorTime"])
            );
        }
        "on-change" | "onChange" | "on_change" => {
            ensure!(!periodic, "on-change 不支持 periodic 参数");
            xml += "<yp:on-change>";
            xml += &element("yp:dampening-period", &v["dampeningPeriod"]);
            xml += &element("yp:sync-on-start", &v["syncOnStart"]);
            let excluded = first(v, &["excludedChanges", "excludedChange"]);
            if !excluded.is_null() {
                for item in excluded
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or(std::slice::from_ref(excluded))
                {
                    ensure!(
                        matches!(
                            item.as_str(),
                            Some("create" | "delete" | "replace" | "insert" | "move")
                        ),
                        "无效的 excluded-change"
                    );
                    xml += &element("yp:excluded-change", item);
                }
            }
            xml += "</yp:on-change>";
        }
        _ => bail!("无效的 updateTrigger"),
    }
    Ok(xml)
}

pub(in crate::netconf) fn build(state: &State, v: &Value) -> Result<String> {
    let op = string(v, "operation");
    let establish = op == "establish-subscription";
    let mut body = String::new();
    let requested = scalar(first(
        v,
        &[
            "publisherSubscriptionId",
            "deviceSubscriptionId",
            "id",
            "subscriptionId",
        ],
    ));
    let existing = state.subscriptions.iter().rev().find(|s| {
        state.current(s) && (s["id"] == requested || s["publisherSubscriptionId"] == requested)
    });
    if !establish {
        // Resolve local IDs before rewriting to device IDs. A publisher may
        // reuse a terminated subscription's number within the same session.
        if op != "kill-subscription" || requested.parse::<u32>().is_err() {
            check_owner(existing)?;
        }
        let id = existing
            .and_then(|s| s["publisherSubscriptionId"].as_str())
            .unwrap_or(&requested)
            .parse::<u32>()?;
        body = format!("<id>{id}</id>");
        if op != "modify-subscription" {
            let ns = if op == "resync-subscription" {
                PUSH
            } else {
                SN
            };
            return Ok(format!(r#"<{op} xmlns="{ns}">{body}</{op}>"#));
        }
        if !first(
            v,
            &[
                "stream",
                "replayStartTime",
                "dscp",
                "weighting",
                "dependency",
                "encoding",
                "syncOnStart",
                "excludedChanges",
                "excludedChange",
            ],
        )
        .is_null()
        {
            return Err(failure(
                "NETCONF_SUBSCRIPTION_PARAMETER_IMMUTABLE",
                "不能修改订阅建立时的只读参数",
                Value::Null,
            ));
        }
        if v["clearFilter"] == true
            || ["streamFilter", "datastoreFilter", "filter"]
                .iter()
                .any(|key| matches!(v[*key]["type"].as_str(), Some("clear" | "none" | "remove")))
            || matches!(
                first(v, &["filterMode", "filterAction"]).as_str(),
                Some("clear" | "none" | "remove")
            )
        {
            return Err(failure(
                "NETCONF_SUBSCRIPTION_FILTER_CLEAR_UNSUPPORTED",
                "不能通过 modify-subscription 清除过滤器",
                Value::Null,
            ));
        }
    }
    let previous = if establish {
        &Value::Null
    } else {
        existing.unwrap_or(&Value::Null)
    };
    let push = v["targetType"] == "datastore"
        || matches!(
            v["subscriptionType"].as_str(),
            Some("yang-push" | "rfc8641")
        )
        || !first(
            v,
            &[
                "datastore",
                "updateTrigger",
                "datastoreFilter",
                "datastoreFilterName",
                "selectionFilterRef",
                "trigger",
                "mode",
                "period",
                "dampeningPeriod",
            ],
        )
        .is_null()
        || (v["targetType"].is_null() && previous["targetType"] == "datastore");
    if !previous.is_null()
        && (push != (previous["targetType"] == "datastore")
            || (matches!(v["targetType"].as_str(), Some("stream" | "datastore"))
                && v["targetType"] != previous["targetType"]))
    {
        return Err(failure(
            "NETCONF_SUBSCRIPTION_TARGET_CHANGE_UNSUPPORTED",
            "不能修改订阅目标类型",
            Value::Null,
        ));
    }
    let mut attrs = String::new();
    if push {
        attrs = format!(r#" xmlns:yp="{PUSH}" xmlns:ds="{DS}""#);
        body += &identity(
            if v["datastore"].is_null() && !previous.is_null() {
                previous
            } else {
                v
            },
            "datastore",
        )?;
    }
    let reference = if push {
        first(
            v,
            &["selectionFilterRef", "datastoreFilterName", "filterName"],
        )
    } else {
        first(v, &["streamFilterName", "filterName"])
    };
    let mut f = if push {
        first(v, &["datastoreFilter", "filter"])
    } else {
        first(v, &["streamFilter", "filter"])
    };
    if f["type"] == "unchanged" {
        f = &Value::Null;
    }
    if !reference.is_null() {
        body += &filter(&json!({"type":"reference","name":reference}), push)?;
    } else {
        if !establish && !push && f.is_null() {
            f = &previous["filter"];
            if f.is_null() {
                return Err(failure(
                    "NETCONF_SUBSCRIPTION_TARGET_REQUIRED",
                    "修改事件订阅必须指定 filter",
                    Value::Null,
                ));
            }
        }
        body += &filter(f, push)?;
    }
    if establish && !push {
        body += &format!(
            "<stream>{}</stream>",
            escape(
                v["stream"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("NETCONF")
            )
        );
        body += &element("replay-start-time", &v["replayStartTime"]);
    }
    for (key, name) in [
        ("stopTime", "stop-time"),
        ("dscp", "dscp"),
        ("weighting", "weighting"),
        ("dependency", "dependency"),
    ] {
        body += &element(name, &v[key]);
    }
    if !string(v, "encoding").is_empty() {
        body += &identity(v, "encoding")?;
    }
    if push {
        body += &update(v)?;
    }
    Ok(format!(r#"<{op} xmlns="{SN}"{attrs}>{body}</{op}>"#))
}
