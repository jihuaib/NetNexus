//! The built-in SMI definitions are data, independent of the JavaScript runtime.
//! A published index is immutable, so trap intake never waits for compilation.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

pub type Enum = BTreeMap<String, String>;
// Each subidentifier can use all decimal digits of u32 plus its separator.
const MAX_OID_BYTES: usize = mib_rs::MAX_INSTANCE_OID_ARCS * (u32::MAX.ilog10() as usize + 2);

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Definition {
    pub module: String,
    pub name: String,
    pub kind: String,
    pub syntax: String,
    pub access: String,
    pub status: String,
    pub description: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub enums: Enum,
    pub column: bool,
}

impl Definition {
    fn readable(&self) -> bool {
        self.kind == "OBJECT-TYPE"
            && matches!(
                self.access.as_str(),
                "read-only" | "read-write" | "read-create"
            )
    }
    fn writable(&self) -> bool {
        self.kind == "OBJECT-TYPE"
            && matches!(
                self.access.as_str(),
                "write-only" | "read-write" | "read-create"
            )
    }
    fn value_node(&self) -> bool {
        self.readable() || self.writable()
    }
    fn role(&self) -> &'static str {
        if self.writable() {
            "read-write"
        } else if self.readable() {
            "read-only"
        } else if matches!(self.kind.as_str(), "NOTIFICATION-TYPE" | "TRAP-TYPE")
            || self.access == "accessible-for-notify"
        {
            "notify-only"
        } else if self.access == "not-accessible" {
            "not-accessible"
        } else if self.kind == "OBJECT-TYPE" {
            "object"
        } else {
            "container"
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub requested_files: Vec<String>,
    pub loaded_files: Vec<Value>,
    pub skipped_files: Vec<Value>,
    pub failed_files: Vec<Value>,
    pub modules: Vec<String>,
}

#[derive(Default, Deserialize, Serialize)]
pub struct Index {
    pub report: Report,
    pub definitions: HashMap<String, Definition>,

    #[serde(skip)]
    pub cache_hit: bool,
    #[serde(skip)]
    children: HashMap<String, Vec<String>>,
}

fn prefixes(oid: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(oid), |part| {
        part.rsplit_once('.').map(|(parent, _)| parent)
    })
}

fn arcs(oid: &str) -> impl Iterator<Item = u32> + '_ {
    oid.split('.').filter_map(|arc| arc.parse().ok())
}

impl Index {
    pub fn initial() -> Self {
        let mut index = Self {
            definitions: super::parser::BASE.clone(),
            ..Self::default()
        };
        index.rebuild();
        index
    }

    pub fn rebuild(&mut self) {
        self.children.clear();
        for oid in self.definitions.keys() {
            let parent = self.parent(oid).to_owned();
            self.children.entry(parent).or_default().push(oid.clone());
        }
        for list in self.children.values_mut() {
            list.sort_unstable_by(|a, b| arcs(a).cmp(arcs(b)));
        }
    }

    pub fn summary(&self) -> Value {
        let mut summary = json!(self.report);
        summary["cacheHit"] = json!(self.cache_hit);
        summary["expandedFileCount"] = json!(
            self.report.loaded_files.len()
                + self.report.skipped_files.len()
                + self.report.failed_files.len()
        );
        summary["baseModules"] = json!(super::parser::STANDARD_MODULES);
        summary["totalObjects"] = json!(self.definitions.len());
        summary["oidTree"] = self.children("");
        summary
    }

    fn parent<'a>(&self, oid: &'a str) -> &'a str {
        prefixes(oid)
            .skip(1)
            .find(|key| self.definitions.contains_key(*key))
            .unwrap_or("")
    }

    fn path(&self, oid: &str) -> String {
        if oid == "0.0" {
            return "null".into();
        }
        let mut names = Vec::new();
        for key in prefixes(oid) {
            if let Some(def) = self.definitions.get(key) {
                names.push(def.name.as_str());
            } else {
                names.push(match key {
                    "1" => "iso",
                    "0" => "ccitt",
                    "2" => "joint-iso-ccitt",
                    _ => key.rsplit('.').next().unwrap_or_default(),
                });
            }
        }
        names.reverse();
        names.join(".")
    }

    fn is_column(&self, parent: &str) -> bool {
        let Some(def) = self.definitions.get(parent) else {
            return false;
        };
        if def.kind != "OBJECT-TYPE" || def.access != "not-accessible" {
            return false;
        }
        if def.name.to_ascii_lowercase().ends_with("entry") {
            return true;
        }
        let syntax = def.syntax.replace(' ', "").to_ascii_lowercase();
        !matches!(
            syntax.as_str(),
            "integer"
                | "integer32"
                | "unsigned32"
                | "counter32"
                | "counter64"
                | "gauge32"
                | "timeticks"
                | "octetstring"
                | "objectidentifier"
                | "oid"
                | "ipaddress"
                | "boolean"
        ) && self.children[parent]
            .iter()
            .filter(|key| self.definitions[*key].value_node())
            .nth(1)
            .is_some()
    }

    fn node(&self, oid: &str, def: &Definition) -> Value {
        let column = def.value_node() && (def.column || self.is_column(self.parent(oid)));
        let scalar = def.value_node() && !column;
        let enums = &def.enums;
        json!({
            "objectName":def.name, "moduleName":def.module,
            "moduleQualifiedName":format!("{}::{}",def.module,def.name),
            "pathName":self.path(oid), "macro":def.kind, "syntax":def.syntax, "status":def.status,
            "description":def.description,"maxAccess":def.access, "enumValues":enums,
            "canGet":def.readable(), "canSet":def.writable(), "notifyOnly":def.role()=="notify-only",
            "nodeRole":def.role(), "isScalar":scalar,"isTableColumn":column,
            "queryOid":if scalar { format!("{oid}.0") } else {oid.to_owned()}
        })
    }

    pub fn children(&self, parent: &str) -> Value {
        let key = parent.trim().trim_start_matches('.');
        let Some(children) = self.children.get(key) else {
            return json!([]);
        };
        Value::Array(
            children
                .iter()
                .map(|oid| {
                    let def = &self.definitions[oid];
                    let mut node = self.node(oid, def);
                    let has_children = self.children.contains_key(oid);
                    node["key"] = json!(oid);
                    node["title"] = json!(def.name);
                    node["oid"] = json!(oid);
                    node["hasChildren"] = json!(has_children);
                    node["isLeaf"] = json!(!has_children);
                    node["children"] = json!([]);
                    node
                })
                .collect(),
        )
    }

    fn best<'a>(&self, oid: &'a str) -> Option<(&'a str, &Definition)> {
        if oid.len() > MAX_OID_BYTES {
            return None;
        }
        prefixes(oid).find_map(|key| {
            self.definitions
                .get(key)
                .map(|definition| (key, definition))
        })
    }

    pub fn translate(&self, oid: &str) -> Value {
        let oid = oid.trim().trim_start_matches('.');
        let Some((key, def)) = self.best(oid) else {
            return json!({"oid":oid,"matched":false});
        };
        let mut node = self.node(key, def);
        for field in ["macro", "maxAccess", "status", "description"] {
            if node[field] == "" {
                node[field] = Value::Null;
            }
        }
        let mut path: Vec<_> = prefixes(key)
            .filter(|k| self.definitions.contains_key(*k))
            .collect();
        path.reverse();
        node["treePath"] = json!(path);
        node["oid"] = json!(oid);
        node["matched"] = json!(true);
        node["matchedOid"] = json!(key);
        node["instanceSuffix"] = json!(oid[key.len()..].trim_start_matches('.'));
        node
    }

    pub fn enrich(&self, varbind: &mut Value) {
        let Some(fields) = varbind.as_object_mut() else {
            return;
        };
        let string = |field: &str| {
            fields
                .get(field)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let oid = string("oid");
        let value = match fields.get("value") {
            Some(Value::Number(n)) => n.to_string(),
            _ => string("value"),
        };
        let is_oid = ["type", "typeName"].into_iter().any(|key| {
            matches!(
                string(key).as_str(),
                "OID" | "ObjectIdentifier" | "OBJECT IDENTIFIER"
            )
        });
        let oid = oid.trim_start_matches('.');
        let matched = self.best(oid);
        for (prefix, input, info) in [
            ("oid", oid, matched),
            (
                "value",
                value.as_str(),
                if is_oid { self.best(&value) } else { None },
            ),
        ] {
            let (name, path, suffix) = if let Some((key, def)) = info {
                (
                    format!("{}::{}", def.module, def.name),
                    self.path(key),
                    input[key.len()..].trim_start_matches('.'),
                )
            } else {
                (String::new(), String::new(), "")
            };
            fields.insert(format!("{prefix}Name"), json!(name));
            fields.insert(format!("{prefix}Path"), json!(path));
            fields.insert(format!("{prefix}Instance"), json!(suffix));
        }
        fields.insert("oidMatched".into(), json!(matched.is_some()));
        let empty = Definition::default();
        let def = matched.map_or(&empty, |(_, def)| def);
        for (key, item) in [
            ("oidModule", &def.module),
            ("oidObject", &def.name),
            ("oidDescription", &def.description),
            ("oidSyntax", &def.syntax),
            ("oidMacro", &def.kind),
        ] {
            fields.insert(key.into(), json!(item));
        }
        fields.remove("enumName");
        fields.remove("displayValue");
        let enums = &def.enums;
        if let Some(name) = enums.get(value.trim()) {
            fields.insert("enumName".into(), json!(name));
            fields.insert("displayValue".into(), json!(format!("{name} ({value})")));
        }
    }
}
