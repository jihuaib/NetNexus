//! Normalize RFC 8525, RFC 7895, RFC 6022 and hello inventories. Feature
//! eligibility is always evaluated per implemented module, never by suffix.
use super::*;
use std::collections::BTreeSet;

const LIBRARY: &str = "urn:ietf:params:xml:ns:yang:ietf-yang-library";
const MONITOR: &str = "urn:ietf:params:xml:ns:yang:ietf-netconf-monitoring";
const NOTIFY_CAP: &str = "urn:ietf:params:netconf:capability:notification:1.0";
const INTERLEAVE_CAP: &str = "urn:ietf:params:netconf:capability:interleave:1.0";
const DISCOVERY_TIMEOUT_MS: u64 = 30000;
const SCHEMA_TIMEOUT_MS: u64 = 120000;

fn query(uri: &str) -> HashMap<String, String> {
    let query = uri.split_once('?').map_or("", |(_, s)| s);
    url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect()
}

fn csv(value: Option<&String>) -> Vec<&str> {
    value
        .into_iter()
        .flat_map(|s| s.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

fn module_features(
    info: &Value,
    inventory: &Value,
    name: &str,
    ns: &str,
) -> (bool, BTreeSet<String>) {
    let mut features = BTreeSet::new();
    let mut present = false;
    for cap in info["capabilities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let q = query(cap);
        if cap.split('?').next() == Some(ns) || q.get("module").is_some_and(|n| n == name) {
            present = true;
            features.extend(csv(q.get("features")).into_iter().map(str::to_lowercase));
        }
    }
    for module in inventory["modules"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["name"] == name && m["implemented"] != false)
    {
        present = true;
        features.extend(
            module["features"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_lowercase),
        );
    }
    (present, features)
}

pub(super) fn apply_support(info: &mut Value, inventory: &Value) {
    let has = |name: &str| {
        info["capabilities"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .any(|s| s.split('?').next() == Some(name))
    };
    let notification = has(NOTIFY_CAP);
    let interleave = has(INTERLEAVE_CAP);
    let (sn, snf) = module_features(info, inventory, "ietf-subscribed-notifications", SN);
    let (yp, ypf) = module_features(info, inventory, "ietf-yang-push", PUSH);
    let encode_xml = snf.contains("encode-xml");
    let modern = sn && encode_xml;
    let push = modern && yp;
    info["supportsNotification"] = json!(notification);
    info["supportsInterleave"] = json!(interleave);
    info["supportsSubscribedNotifications"] = json!(modern);
    info["supportsYangPush"] = json!(push);
    info["capabilitySupport"] = json!({"notification":notification,"interleave":interleave,
        "subscribedNotificationsModule":sn,"yangPushModule":yp,"encodeXml":encode_xml,"rfc8640":modern,
        "subscribedNotifications":modern,"modernNotifications":modern,"yangPush":push,
        "subscribedNotificationFeatures":snf,"yangPushFeatures":ypf});
    info["notificationFeatures"] = json!({"rfc5277":notification,"rfc8639":modern,"rfc8640":modern,
        "rfc8641":push,"yangPush":push,"subscribedNotificationFeatures":snf,"yangPushFeatures":ypf});
}

fn blank(source: &str) -> Value {
    json!({"source":source,"contentId":null,"moduleSetId":null,"modules":[],"moduleSets":[],"schemas":[],"datastores":[]})
}
fn texts<'a>(node: Node<'a, '_>, name: &'a str) -> Vec<&'a str> {
    children(node, name)
        .filter_map(|n| n.text())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect()
}

fn locations<'a>(node: Node<'a, '_>) -> (Vec<&'a str>, &'static str) {
    let mut locations = texts(node, "location");
    locations.extend(texts(node, "schema"));
    let mut seen = HashSet::new();
    locations.retain(|value| seen.insert(*value));
    let format = if locations.iter().any(|s| {
        s.split(['?', '#'])
            .next()
            .unwrap_or_default()
            .to_lowercase()
            .ends_with(".yin")
    }) {
        "yin"
    } else {
        "yang"
    };
    (locations, format)
}

fn module(node: Node<'_, '_>, source: &str, set: Option<&str>) -> Value {
    let conformance = if node.has_tag_name("import-only-module") {
        "import"
    } else {
        text(node, "conformance-type").unwrap_or("implement")
    };
    let deviations: Vec<_> = children(node, "deviation")
        .filter_map(|d| {
            let name = text(d, "name").or_else(|| d.text())?.trim();
            (!name.is_empty()).then(|| json!({"name":name, "revision":text(d, "revision")}))
        })
        .collect();
    let submodules: Vec<_> = children(node, "submodule")
        .filter_map(|s| {
            let name = text(s, "name")?;
            let (urls, format) = locations(s);
            Some(json!({
                "name":name, "revision":text(s,"revision"), "locations":urls, "source":source, "format":format
            }))
        })
        .collect();
    let (urls, format) = locations(node);
    let mut features = texts(node, "feature");
    let mut seen = HashSet::new();
    features.retain(|v| seen.insert(*v));
    json!({
        "name":text(node,"name").or_else(||text(node,"identifier")),
        "revision":text(node,"revision").or_else(||text(node,"version")),
        "namespace":text(node,"namespace"), "locations":urls, "format":text(node,"format").unwrap_or(format),
        "features":features, "deviations":deviations, "submodules":submodules, "conformanceType":conformance,
        "implemented":!matches!(conformance,"import"|"import-only"|"import_only"),
        "moduleSet":set, "moduleSetNames":set.into_iter().collect::<Vec<_>>(), "source":source
    })
}

fn merge(entries: Vec<Value>) -> Vec<Value> {
    let mut merged: Vec<Value> = Vec::new();
    let mut index = HashMap::<_, usize>::new();
    for m in entries {
        if string(&m, "name").is_empty() {
            continue;
        }
        let id = ["name", "revision", "namespace", "conformanceType"]
            .map(|key| string(&m, key).to_owned());
        if let Some(&i) = index.get(&id) {
            for key in [
                "features",
                "locations",
                "deviations",
                "submodules",
                "moduleSetNames",
            ] {
                let values = merged[i][key].as_array_mut().unwrap();
                for v in m[key].as_array().into_iter().flatten() {
                    if !values.contains(v) {
                        values.push(v.clone())
                    }
                }
            }
        } else {
            index.insert(id, merged.len());
            merged.push(m);
        }
    }
    merged
}

fn from_hello(caps: &Value) -> Value {
    let mut inventory = blank("hello");
    let modules = caps.as_array().into_iter().flatten().filter_map(Value::as_str)
        .filter_map(|cap| {
            let q = query(cap);
            let name = q.get("module")?;
            let deviations: Vec<_> = csv(q.get("deviations")).into_iter()
                .map(|name| json!({"name":name,"revision":null})).collect();
            Some(json!({
                "name":name, "revision":q.get("revision"), "namespace":cap.split('?').next(),
                "locations":[], "format":"yang", "features":csv(q.get("features")), "deviations":deviations,
                "submodules":[], "conformanceType":"implement", "implemented":true,
                "moduleSet":null, "moduleSetNames":[], "source":"hello"
            }))
        })
        .collect();
    inventory["modules"] = Value::Array(merge(modules));
    inventory
}

fn parse(source: &str, container: &str, xml: &str) -> Result<Value> {
    let doc = Document::parse(xml)?;
    let root = doc.root_element();
    rpc::require_success(root)?;
    let data = child(root, "data").context("设备未返回 data")?;
    let parent = data
        .descendants()
        .find(|n| n.has_tag_name(container))
        .context("设备未返回模型清单")?;
    let mut inventory = blank(source);
    let mut entries = vec![];
    match source {
        "rfc8525" => {
            inventory["contentId"] = json!(text(parent, "content-id"));
            inventory["moduleSets"] = Value::Array(
                children(parent, "module-set")
                    .map(|set| {
                        let name = text(set, "name");
                        let modules: Vec<_> = children(set, "module")
                            .map(|m| module(m, source, name))
                            .collect();
                        let imports: Vec<_> = children(set, "import-only-module")
                            .map(|m| module(m, source, name))
                            .collect();
                        let set =
                            json!({"name":name,"modules":modules,"importOnlyModules":imports});
                        entries.extend(modules);
                        entries.extend(imports);
                        set
                    })
                    .collect(),
            );
            inventory["schemas"] = Value::Array(
                children(parent, "schema")
                    .map(|n| json!({"name":text(n,"name"),"moduleSets":texts(n,"module-set")}))
                    .collect(),
            );
            inventory["datastores"] = Value::Array(
                children(parent, "datastore")
                    .map(|n| json!({"name":text(n,"name"),"schema":text(n,"schema")}))
                    .collect(),
            );
        }
        "rfc7895" => {
            inventory["moduleSetId"] = json!(text(parent, "module-set-id"));
            entries.extend(children(parent, "module").map(|n| module(n, source, None)));
        }
        _ => {
            entries.extend(children(parent, "schema").map(|n| module(n, source, None)));
            inventory["schemas"] = Value::Array(entries.iter().map(|m| {
                json!({
                    "identifier":m["name"], "version":m["revision"], "namespace":m["namespace"],
                    "format":m["format"], "locations":m["locations"]
                })
            }).collect());
        }
    }
    inventory["modules"] = Value::Array(merge(entries));
    ensure!(inventory["modules"].get(0).is_some(), "模型清单为空");
    Ok(inventory)
}

impl Netconf {
    // A device may advertise the YANG library in hello and list its subscription
    // features only in the inventory. Wait for the in-flight refresh in this case.
    pub(super) async fn wait_for_discovery(&self, profile: &str) -> Result<()> {
        let (generation, mut events) = {
            let state = self.0.state.lock().unwrap();
            if !state.matches(profile)
                || state.info["capabilityDiscoveryPending"] != true
                || state.info["capabilitySupport"]["subscribedNotificationsModule"] == true
            {
                return Ok(());
            }
            (state.generation, state.events.subscribe())
        };
        loop {
            match events.recv().await {
                Ok(event) if event["type"] != "netconf:sessionEvent" => continue,
                Err(broadcast::error::RecvError::Closed) => bail!("NETCONF 会话已关闭"),
                _ => {}
            }
            let state = self.0.state.lock().unwrap();
            ensure!(state.generation == generation, "NETCONF 会话已切换");
            if state.info["capabilityDiscoveryPending"] != true || state.writer.is_none() {
                return Ok(());
            }
        }
    }

    pub(super) async fn discover(&self, id: &str) -> Result<Value> {
        let (generation, caps, limit) = {
            let mut s = self.0.state.lock().unwrap();
            ensure!(s.matches(id) && s.writer.is_some(), "请先连接 NETCONF 设备");
            s.info["capabilityDiscoveryPending"] = json!(true);
            s.emit_state();
            (
                s.generation,
                s.info["capabilities"].clone(),
                s.rpc_timeout.as_millis().min(DISCOVERY_TIMEOUT_MS.into()),
            )
        };
        let mut attempts = vec![];
        let mut result = None;
        for (source, container, filter) in [
            (
                "rfc8525",
                "yang-library",
                format!(r#"<yang-library xmlns="{LIBRARY}"/>"#),
            ),
            (
                "rfc7895",
                "modules-state",
                format!(r#"<modules-state xmlns="{LIBRARY}"/>"#),
            ),
            (
                "rfc6022",
                "schemas",
                format!(r#"<netconf-state xmlns="{MONITOR}"><schemas/></netconf-state>"#),
            ),
        ] {
            ensure!(
                self.0.state.lock().unwrap().generation == generation,
                "NETCONF 会话已切换"
            );
            let get = format!(r#"<get><filter type="subtree">{filter}</filter></get>"#);
            match self
                .exchange(id, json!({"timeout":limit}), Some(get))
                .await
                .and_then(|r| parse(source, container, &r.xml))
            {
                Ok(v) => {
                    attempts.push(json!({"source":source,"ok":true}));
                    result = Some(v);
                    break;
                }
                Err(e) => attempts
                    .push(json!({"source":source,"ok":false,"error":{"message":e.to_string()}})),
            }
        }
        let mut inventory = result.unwrap_or_else(|| {
            let v = from_hello(&caps);
            attempts.push(json!({"source":"hello","ok":v["modules"].get(0).is_some()}));
            v
        });
        inventory["attempts"] = json!(attempts);
        inventory["profileId"] = json!(id);
        inventory["discoveredAt"] = json!(now());
        let mut s = self.0.state.lock().unwrap();
        ensure!(
            s.generation == generation && s.writer.is_some(),
            "NETCONF 会话已切换"
        );
        apply_support(&mut s.info, &inventory);
        s.info["capabilityDiscoveryPending"] = json!(false);
        let mut snapshot = s.snapshot();
        snapshot["capabilityDiscoveryChanged"] = json!(true);
        s.emit("netconf:sessionEvent", snapshot);
        Ok(inventory)
    }

    pub(super) async fn schema(&self, profile: &str, m: &Value) -> Result<Value> {
        let format = string(m, "format");
        ensure!(
            format.is_empty() || format.eq_ignore_ascii_case("yang"),
            "当前仅支持下载 YANG 格式模型"
        );
        let name = m["name"]
            .as_str()
            .or(m["identifier"].as_str())
            .filter(|s| !s.trim().is_empty())
            .context("缺少模型名称")?;
        let revision = m["revision"]
            .as_str()
            .or(m["version"].as_str())
            .filter(|v| !v.is_empty());
        let version = revision
            .map(|v| format!("<version>{}</version>", escape(v)))
            .unwrap_or_default();
        let rpc = format!(
            r#"<get-schema xmlns="{MONITOR}"><identifier>{}</identifier>{version}<format>yang</format></get-schema>"#,
            escape(name)
        );
        let reply = self
            .exchange(profile, json!({"timeout":SCHEMA_TIMEOUT_MS}), Some(rpc))
            .await?;
        let doc = Document::parse(&reply.xml)?;
        let root = doc.root_element();
        rpc::require_success(root)?;
        let data = child(root, "data").context("设备未返回 YANG 模型")?;
        let content: String = data
            .children()
            .filter(Node::is_text)
            .filter_map(|n| n.text())
            .collect();
        ensure!(!content.trim().is_empty(), "设备返回了空的 YANG 模型");
        let suffix = revision.map_or_else(String::new, |rev| format!("@{rev}"));
        Ok(json!({
            "identifier":name, "version":revision, "format":"yang", "content":content.trim(),
            "source":format!("netconf://{profile}/{name}{suffix}")
        }))
    }
}
