//! In-memory NETCONF datastores and schema inventory for the standalone device.
//! Edits happen on a private copy, including validation-only requests.
use super::{child, escape, filter, text, RpcError, RpcResult, MOCK};
use roxmltree::Node;
use std::{collections::BTreeMap, fmt::Write, time::Instant};

const LIBRARY: &str = "urn:ietf:params:xml:ns:yang:ietf-yang-library";
const DATASTORES: &str = "urn:ietf:params:xml:ns:yang:ietf-datastores";
const MONITORING: &str = "urn:ietf:params:xml:ns:yang:ietf-netconf-monitoring";
const STORE_NAMES: [&str; 3] = ["running", "candidate", "startup"];
const DEVICE: &str = "netnexus-mock-device";
const NOTIFICATIONS: &str = "ietf-subscribed-notifications";
const PUSH: &str = "ietf-yang-push";

struct Model {
    name: &'static str,
    revision: &'static str,
    namespace: &'static str,
    source: &'static str,
}

impl Model {
    fn features(&self) -> &'static [&'static str] {
        match self.name {
            DEVICE => &["interface-counters"],
            NOTIFICATIONS => &["encode-xml", "xpath", "subtree"],
            PUSH => &["on-change"],
            _ => &[],
        }
    }

    fn implemented(&self) -> bool {
        matches!(
            self.name,
            DEVICE | "netnexus-mock-invalid" | NOTIFICATIONS | PUSH
        )
    }

    fn capability(&self) -> String {
        let mut uri = format!(
            "{}?module={}&revision={}",
            self.namespace, self.name, self.revision
        );
        if !self.features().is_empty() {
            uri.push_str("&features=");
            uri.push_str(&self.features().join(","));
        }
        uri
    }
}

// The desktop libyang build is optional for this tool. The four modules it
// normally installs, and the three device-specific modules, ship with the CLI.
macro_rules! model {
    ($dir:literal, $name:literal, $revision:literal, $ns:expr) => {
        Model {
            name: $name,
            revision: $revision,
            namespace: $ns,
            source: include_str!(concat!($dir, "/", $name, "@", $revision, ".yang")),
        }
    };
    ($dir:literal, $name:literal, $revision:literal) => {
        model!(
            $dir,
            $name,
            $revision,
            concat!("urn:ietf:params:xml:ns:yang:", $name)
        )
    };
}
macro_rules! iana {
    ($name:literal, $revision:literal) => {
        model!("../../../../../resources/libyang/iana", $name, $revision)
    };
}

static MODELS: &[Model] = &[
    model!("../../yang", "netnexus-mock-device", "2026-07-18", MOCK),
    model!(
        "../../yang",
        "netnexus-mock-types",
        "2026-07-18",
        "urn:netnexus:params:xml:ns:yang:mock-types"
    ),
    model!(
        "../../yang",
        "netnexus-mock-invalid",
        "2026-07-18",
        "urn:netnexus:params:xml:ns:yang:mock-invalid"
    ),
    iana!("ietf-interfaces", "2018-02-20"),
    iana!("ietf-ip", "2018-02-22"),
    iana!("ietf-netconf-acm", "2018-02-14"),
    iana!("ietf-network-instance", "2019-01-21"),
    iana!("ietf-restconf", "2017-01-26"),
    iana!("ietf-subscribed-notifications", "2019-09-09"),
    iana!("ietf-yang-patch", "2017-02-22"),
    iana!("ietf-yang-push", "2019-09-09"),
    model!("../../yang", "ietf-datastores", "2018-02-14"),
    model!("../../yang", "ietf-inet-types", "2025-12-22"),
    model!("../../yang", "ietf-yang-schema-mount", "2019-01-14"),
    model!("../../yang", "ietf-yang-types", "2025-12-22"),
];

fn model_named(name: &str) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.name == name)
}

pub(super) fn models_available() -> bool {
    [NOTIFICATIONS, PUSH]
        .iter()
        .all(|name| model_named(name).is_some_and(|m| !m.source.is_empty()))
}

pub(super) fn namespaces() -> Vec<(String, String)> {
    MODELS
        .iter()
        .map(|m| (m.name.into(), m.namespace.into()))
        .collect()
}

pub(super) fn implemented_namespaces() -> Vec<(String, String)> {
    MODELS
        .iter()
        .filter(|m| m.implemented())
        .map(|m| (m.name.into(), m.namespace.into()))
        .collect()
}

pub(super) fn capabilities() -> Vec<String> {
    let mut out: Vec<String> = [
        "urn:ietf:params:netconf:base:1.0",
        "urn:ietf:params:netconf:base:1.1",
        "urn:ietf:params:netconf:capability:xpath:1.0",
        "urn:ietf:params:netconf:capability:writable-running:1.0",
        "urn:ietf:params:netconf:capability:candidate:1.0",
        "urn:ietf:params:netconf:capability:startup:1.0",
        "urn:ietf:params:netconf:capability:validate:1.1",
        "urn:ietf:params:netconf:capability:notification:1.0",
        "urn:ietf:params:netconf:capability:interleave:1.0",
        "urn:ietf:params:netconf:capability:yang-library:1.1?revision=2019-01-04&content-id=netnexus-mock-1",
    ].into_iter().map(str::to_owned).collect();
    if models_available() {
        out.extend(
            [NOTIFICATIONS, PUSH]
                .into_iter()
                .filter_map(model_named)
                .map(Model::capability),
        );
    }
    out.push(format!(
        "{MONITORING}?module=ietf-netconf-monitoring&revision=2010-10-04"
    ));
    out.extend(
        MODELS
            .iter()
            .filter(|m| m.name.starts_with("netnexus-mock-"))
            .map(Model::capability),
    );
    out
}

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new("invalid-value", message)
}

fn schema(node: Node<'_, '_>) -> RpcResult<String> {
    let id = text(node, "identifier");
    let version = text(node, "version");
    let format = text(node, "format");
    let model = model_named(id).ok_or_else(|| invalid(format!("unknown YANG module: {id}")))?;
    if !version.is_empty() && version != model.revision {
        return Err(invalid(format!("unknown revision for {id}: {version}")));
    }
    if !format.is_empty() && !format.eq_ignore_ascii_case("yang") {
        return Err(invalid("only YANG format is available"));
    }
    let source = model.source.replace("]]>", "]]]]><![CDATA[>");
    Ok(format!(
        r#"<data xmlns="{MONITORING}"><![CDATA[{source}]]></data>"#
    ))
}

#[derive(Clone)]
struct Interface {
    name: String,
    description: String,
    enabled: bool,
    mtu: u16,
}

impl Interface {
    fn new(name: &str, description: &str) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            enabled: true,
            mtu: 1500,
        }
    }

    fn edit(&mut self, node: Node<'_, '_>) -> RpcResult<()> {
        if child(node, "description").is_some() {
            self.description = text(node, "description").into();
        }
        if child(node, "enabled").is_some() {
            self.enabled = match text(node, "enabled") {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => return Err(invalid("enabled must be true or false")),
            };
        }
        if child(node, "mtu").is_some() {
            self.mtu = text(node, "mtu")
                .parse::<u16>()
                .ok()
                .filter(|n| (576..=9216).contains(n))
                .ok_or_else(|| invalid("mtu must be an integer between 576 and 9216"))?;
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
struct Config {
    hostname: String,
    location: String,
    contact: String,
    interfaces: Vec<Interface>,
}

impl Config {
    fn initial() -> Self {
        Self {
            hostname: "netnexus-mock".into(),
            location: "local-lab".into(),
            contact: "netnexus@example.test".into(),
            interfaces: vec![
                Interface::new("eth0", "Management interface"),
                Interface::new("loopback0", "Mock loopback interface"),
            ],
        }
    }

    fn edited(&self, node: Node<'_, '_>) -> RpcResult<Self> {
        let config = child(node, "config")
            .filter(|n| {
                n.children()
                    .any(|c| c.is_element() || c.text().is_some_and(|s| !s.trim().is_empty()))
            })
            .ok_or_else(|| {
                RpcError::new(
                    "missing-element",
                    "edit-config requires a non-empty config element",
                )
            })?;
        let mut next = if text(node, "default-operation") == "replace" {
            Self::default()
        } else {
            self.clone()
        };
        let find = |name: &str| {
            config
                .descendants()
                .find(|n| n.is_element() && n.tag_name().name() == name)
        };
        let system = find("system");
        let interfaces = find("interfaces");
        if system.is_none() && interfaces.is_none() {
            return Err(RpcError::new(
                "unknown-element",
                "config contains no nodes from netnexus-mock-device",
            ));
        }
        if let Some(system) = system {
            for (name, dst) in [
                ("hostname", &mut next.hostname),
                ("location", &mut next.location),
                ("contact", &mut next.contact),
            ] {
                if child(system, name).is_some() {
                    *dst = text(system, name).into();
                }
            }
        }
        if let Some(interfaces) = interfaces {
            for item in interfaces
                .children()
                .filter(|n| n.is_element() && n.tag_name().name() == "interface")
            {
                let name = text(item, "name");
                if name.is_empty() {
                    return Err(RpcError::new(
                        "missing-element",
                        "interface name is required",
                    ));
                }
                let operation = item
                    .attributes()
                    .find(|a| a.name() == "operation")
                    .map(|a| a.value().to_ascii_lowercase());
                let index = next.interfaces.iter().position(|i| i.name == name);
                if matches!(operation.as_deref(), Some("delete" | "remove")) {
                    if let Some(i) = index {
                        next.interfaces.remove(i);
                    }
                } else if let Some(i) = index {
                    next.interfaces[i].edit(item)?;
                } else {
                    let mut interface = Interface::new(name, "");
                    interface.edit(item)?;
                    next.interfaces.push(interface);
                }
            }
        }
        Ok(next)
    }

    fn xml(&self, operational: bool) -> String {
        let mut xml = format!(
            r#"<system xmlns="{MOCK}"><hostname>{}</hostname><location>{}</location><contact>{}</contact></system><interfaces xmlns="{MOCK}">"#,
            escape(&self.hostname),
            escape(&self.location),
            escape(&self.contact)
        );
        for (i, item) in self.interfaces.iter().enumerate() {
            write!(xml,"<interface><name>{}</name><description>{}</description><enabled>{}</enabled><mtu>{}</mtu>",
                escape(&item.name),escape(&item.description),item.enabled,item.mtu).unwrap();
            if operational {
                let status = if item.enabled { "up" } else { "down" };
                let packets = 1000 + i * 100 + usize::from(item.mtu);
                write!(
                    xml,
                    "<oper-status>{status}</oper-status><packets>{packets}</packets>"
                )
                .unwrap();
            }
            xml.push_str("</interface>");
        }
        xml.push_str("</interfaces>");
        xml
    }
}

pub(super) struct Store {
    configs: BTreeMap<&'static str, Config>,
    pub locks: BTreeMap<&'static str, Option<String>>,
    pub revision: u64,
    pub last_operation: String,
    pub session_count: usize,
    started: Instant,
    reboot_count: u64,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            configs: STORE_NAMES
                .into_iter()
                .map(|s| (s, Config::initial()))
                .collect(),
            locks: STORE_NAMES.into_iter().map(|s| (s, None)).collect(),
            revision: 1,
            last_operation: "server initialized".into(),
            session_count: 0,
            started: Instant::now(),
            reboot_count: 0,
        }
    }
}

fn datastore(
    node: Node<'_, '_>,
    container: &str,
    default: &'static str,
) -> RpcResult<&'static str> {
    let name = child(node, container)
        .and_then(|n| n.children().find(Node::is_element))
        .map(|n| n.tag_name().name())
        .unwrap_or(default);
    STORE_NAMES
        .into_iter()
        .find(|s| *s == name)
        .ok_or_else(|| invalid(format!("unknown datastore: {name}")))
}

impl Store {
    pub(super) fn reset(&mut self) {
        *self = Self {
            started: self.started,
            session_count: self.session_count,
            ..Self::default()
        };
    }

    pub(super) fn disconnect(&mut self, sid: u32) {
        let id = sid.to_string();
        for holder in self.locks.values_mut() {
            if holder.as_ref() == Some(&id) {
                *holder = None;
            }
        }
    }

    fn writable(&self, name: &str, sid: u32) -> RpcResult<()> {
        if let Some(holder) = &self.locks[name] {
            if *holder != sid.to_string() {
                return Err(RpcError::new(
                    "lock-denied",
                    format!("datastore is locked by session {holder}"),
                )
                .info(format!("<session-id>{holder}</session-id>")));
            }
        }
        Ok(())
    }

    fn changed(&mut self, operation: impl Into<String>) {
        self.revision += 1;
        self.last_operation = operation.into();
    }

    pub(super) fn render(&self, name: &str, operational: bool) -> RpcResult<String> {
        let config = self
            .configs
            .get(name)
            .ok_or_else(|| invalid(format!("unknown datastore: {name}")))?;
        let mut xml = config.xml(operational);
        if operational {
            write!(xml,r#"<state xmlns="{MOCK}"><uptime>{}</uptime><session-count>{}</session-count><datastore-revision>{}</datastore-revision><last-operation>{}</last-operation></state>"#,
                self.started.elapsed().as_secs(),self.session_count,self.revision,escape(&self.last_operation)).unwrap();
        }
        Ok(xml)
    }

    pub(super) fn discovery(&self) -> String {
        let id = format!("netnexus-mock-{}", self.revision);
        let mut library = format!(
            r#"<yang-library xmlns="{LIBRARY}" xmlns:ds="{DATASTORES}"><content-id>{id}</content-id><module-set><name>netnexus-mock</name>"#
        );
        let mut modules =
            format!(r#"<modules-state xmlns="{LIBRARY}"><module-set-id>{id}</module-set-id>"#);
        let mut monitoring = format!(r#"<netconf-state xmlns="{MONITORING}"><schemas>"#);
        // RFC 8525 orders implemented modules before imports. RFC 7895 and
        // NETCONF monitoring retain the inventory's insertion order.
        let mut imports = String::new();
        for model in MODELS {
            let Model {
                name,
                revision,
                namespace,
                ..
            } = model;
            let features: String = model
                .features()
                .iter()
                .map(|f| format!("<feature>{f}</feature>"))
                .collect();
            let (kind, tag, output) = if model.implemented() {
                ("implement", "module", &mut library)
            } else {
                ("import", "import-only-module", &mut imports)
            };
            let key = format!("<name>{name}</name><revision>{revision}</revision>");
            write!(output,"<{tag}>{key}<namespace>{namespace}</namespace><location>NETCONF</location>{features}</{tag}>").unwrap();
            write!(modules,"<module>{key}<schema>NETCONF</schema><namespace>{namespace}</namespace><conformance-type>{kind}</conformance-type>{features}</module>").unwrap();
            write!(monitoring,"<schema><identifier>{name}</identifier><version>{revision}</version><format>yang</format><namespace>{namespace}</namespace><location>NETCONF</location></schema>").unwrap();
        }
        library.push_str(&imports);
        library.push_str("</module-set><schema><name>netnexus-mock-schema</name><module-set>netnexus-mock</module-set></schema>");
        for name in STORE_NAMES {
            write!(library,"<datastore><name>ds:{name}</name><schema>netnexus-mock-schema</schema></datastore>").unwrap();
        }
        format!("{library}</yang-library>{modules}</modules-state>{monitoring}</schemas></netconf-state>")
    }

    pub(super) fn rpc(
        &mut self,
        sid: u32,
        op: Node<'_, '_>,
        subscriptions_xml: &str,
    ) -> RpcResult<String> {
        let name = op.tag_name().name();
        match name {
            "get" | "get-config" => {
                let filter = child(op, "filter");
                let mut xml = if name == "get" {
                    self.render("running", true)?
                } else {
                    self.render(datastore(op, "source", "running")?, false)?
                };
                if name == "get" {
                    xml.push_str(subscriptions_xml);
                    if filter.is_some_and(|n| {
                        n.attribute("type")
                            .is_none_or(|t| t.is_empty() || t.eq_ignore_ascii_case("subtree"))
                    }) {
                        xml.push_str(&self.discovery());
                    }
                }
                let data = filter::subtree(&xml, filter)?;
                return Ok(format!("<data>{data}</data>"));
            }
            "get-schema" => return schema(op),
            "edit-config" => {
                let target = datastore(op, "target", "running")?;
                self.writable(target, sid)?;
                let next = self.configs[target].edited(op)?;
                if text(op, "test-option") != "test-only" {
                    self.configs.insert(target, next);
                    self.changed(format!("edit-config {target}"));
                }
            }
            "copy-config" => {
                let target = datastore(op, "target", "running")?;
                let source = datastore(op, "source", "running")?;
                self.writable(target, sid)?;
                self.configs.insert(target, self.configs[source].clone());
                self.changed(format!("copy-config {source} to {target}"));
            }
            "delete-config" => {
                let target = datastore(op, "target", "startup")?;
                if target == "running" {
                    return Err(RpcError::new(
                        "operation-not-supported",
                        "the running datastore cannot be deleted",
                    ));
                }
                self.writable(target, sid)?;
                self.configs.insert(target, Config::default());
                self.changed(format!("delete-config {target}"));
            }
            "lock" => {
                let target = datastore(op, "target", "running")?;
                self.writable(target, sid)?;
                self.locks.insert(target, Some(sid.to_string()));
            }
            "unlock" => {
                let target = datastore(op, "target", "running")?;
                if let Some(holder) = &self.locks[target] {
                    if *holder != sid.to_string() {
                        return Err(RpcError::new(
                            "lock-denied",
                            format!("datastore lock is owned by session {holder}"),
                        ));
                    }
                }
                self.locks.insert(target, None);
            }
            "validate" => {
                let source = datastore(op, "source", "candidate")?;
                if self.configs[source].hostname.is_empty() {
                    return Err(invalid("system hostname must not be empty"));
                }
            }
            "commit" => {
                self.writable("candidate", sid)?;
                self.writable("running", sid)?;
                self.configs
                    .insert("running", self.configs["candidate"].clone());
                self.changed("commit candidate to running");
            }
            "discard-changes" => {
                self.writable("candidate", sid)?;
                self.configs
                    .insert("candidate", self.configs["running"].clone());
                self.changed("discard candidate changes");
            }
            "reboot" => {
                let delay = text(op, "delay")
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .unwrap_or_default();
                self.reboot_count += 1;
                self.changed("reboot requested");
                return Ok(format!(
                    r#"<accepted xmlns="{MOCK}">true</accepted><reboot-count xmlns="{MOCK}">{}</reboot-count><delay xmlns="{MOCK}">{delay}</delay>"#,
                    self.reboot_count
                ));
            }
            _ => {
                return Err(RpcError::new(
                    "operation-not-supported",
                    format!("operation is not supported by the mock device: {name}"),
                )
                .protocol())
            }
        }
        Ok("<ok/>".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use roxmltree::Document;

    fn apply(store: &mut Store, sid: u32, xml: &str) -> RpcResult<String> {
        let request = Document::parse(xml).unwrap();
        store.rpc(sid, request.root_element(), "")
    }

    #[test]
    fn staged_edits_validate_before_mutation_and_honor_locks() {
        let mut store = Store::default();
        let edit="<edit-config><target><candidate/></target><config><system><hostname>edge</hostname></system><interfaces><interface><name>eth0</name><mtu>9000</mtu></interface></interfaces></config></edit-config>";
        let lock = "<lock><target><candidate/></target></lock>";
        assert!(apply(&mut store, 101, lock).is_ok());
        assert!(apply(&mut store, 102, edit).is_err());
        store.disconnect(101);
        assert!(apply(&mut store, 102, &edit.replace("9000", "10000")).is_err());
        assert!(apply(
            &mut store,
            102,
            &edit.replace("<config>", "<test-option>test-only</test-option><config>")
        )
        .is_ok());
        assert_eq!(store.revision, 1);
        assert_eq!(store.configs["candidate"].hostname, "netnexus-mock");
        assert!(apply(&mut store, 102, edit).is_ok());
        assert_eq!(store.configs["running"].interfaces[0].mtu, 1500);
        assert!(apply(&mut store, 102, "<commit/>").is_ok());
        assert_eq!(store.configs["running"].interfaces[0].mtu, 9000);
        assert_eq!(store.revision, 3);
        assert_eq!(store.configs["startup"].hostname, "netnexus-mock");
        assert!(apply(
            &mut store,
            102,
            "<delete-config><target><running/></target></delete-config>"
        )
        .is_err());
        store.session_count = 2;
        store.reset();
        assert_eq!(store.session_count, 2);
        assert_eq!(store.revision, 1);
    }

    #[test]
    fn all_advertised_schemas_are_embedded_and_revision_checked() {
        let mut store = Store::default();
        assert!(models_available());
        let xml = format!("<root>{}</root>", store.discovery());
        let doc = Document::parse(&xml).unwrap();
        assert_eq!(
            doc.descendants()
                .filter(|n| n.has_tag_name("identifier"))
                .count(),
            MODELS.len()
        );
        for model in MODELS {
            let request = format!(
                "<get-schema><identifier>{}</identifier><version>{}</version></get-schema>",
                model.name, model.revision
            );
            let reply = apply(&mut store, 1, &request).ok().unwrap();
            assert_eq!(
                Document::parse(&reply).unwrap().root_element().text(),
                Some(model.source)
            );
            assert!(apply(
                &mut store,
                1,
                &request.replace(model.revision, "1900-01-01")
            )
            .is_err());
        }
    }
}
