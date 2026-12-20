//! Lightweight status and lazy tree compatible with the existing Vue explorer.
use super::{basename, method_kind, method_path, Registry, Snapshot};
use anyhow::{anyhow, Result};
use prost_reflect::{DescriptorPool, FieldDescriptor, Kind};
use serde_json::{json, Value};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

// Identifier alphabet is ASCII. Match the workbench's localeCompare order:
// underscores before dots, then digits and letters, lowercase first on ties.
fn compare_names(a: &str, b: &str) -> Ordering {
    let primary = |c: u8| if c == b'_' { 0 } else { c.to_ascii_lowercase() };
    a.bytes()
        .map(primary)
        .cmp(b.bytes().map(primary))
        .then_with(|| b.cmp(a))
}

fn type_name(field: &FieldDescriptor) -> String {
    let local = |full: &str| {
        let scope = field.parent_message();
        let mut current = scope.full_name();
        while !current.is_empty() {
            if let Some(relative) = full.strip_prefix(current).and_then(|s| s.strip_prefix('.')) {
                return relative.to_owned();
            }
            if current == scope.package_name() {
                break;
            }
            current = current.rsplit_once('.').map_or("", |(parent, _)| parent);
        }
        full.to_owned()
    };
    match field.kind() {
        Kind::Message(m) => local(m.full_name()),
        Kind::Enum(e) => local(e.full_name()),
        _ => field
            .field_descriptor_proto()
            .r#type()
            .as_str_name()
            .trim_start_matches("TYPE_")
            .to_ascii_lowercase(),
    }
}

fn describe_field(field: FieldDescriptor, comment: &str) -> Value {
    let (base, key) = if field.is_map() {
        let kind = field.kind();
        let entry = kind.as_message().unwrap();
        (
            entry.map_entry_value_field(),
            type_name(&entry.map_entry_key_field()),
        )
    } else {
        (field.clone(), String::new())
    };
    let rule = if field.is_map() {
        "map"
    } else if field.is_list() {
        "repeated"
    } else if field.is_required() {
        ""
    } else {
        "optional"
    };
    let kind = base.kind();
    let (resolved, tag) = match &kind {
        Kind::Message(m) => (m.full_name(), "message"),
        Kind::Enum(e) => (e.full_name(), "enum"),
        _ => ("", "scalar"),
    };
    let oneof = field.containing_oneof();
    json!({"name":field.name(),"id":field.number(),"type":type_name(&base),
           "resolvedType":resolved,"resolvedKind":tag,"rule":rule,"keyType":key,
           "oneof":oneof.as_ref().map_or("",|o|o.name()),"comment":comment})
}

pub(super) fn describe(pool: &DescriptorPool, meta: &Snapshot) -> Value {
    let mut services = vec![];
    let mut messages = vec![];
    let mut enums = vec![];
    let mut files = vec![];
    let mut packages = BTreeSet::new();
    let builtins: HashSet<_> = meta.builtins.iter().map(String::as_str).collect();
    let requested: HashSet<_> = meta.requested_files.iter().map(String::as_str).collect();
    let mut comments = HashMap::new();
    // The descriptor pool is in dependency order; the file browser displays
    // each selected file before its imports, in order of selection.
    let mut pending: Vec<_> = meta
        .requested_files
        .iter()
        .rev()
        .filter_map(|name| pool.get_file_by_name(name))
        .collect();
    let mut visited = HashSet::new();
    while let Some(file) = pending.pop() {
        let path = file.name();
        if !visited.insert(path.to_owned()) {
            continue;
        }
        pending.extend(
            file.file_descriptor_proto()
                .dependency
                .iter()
                .rev()
                .filter_map(|name| pool.get_file_by_name(name)),
        );
        files.push(
            json!({"path":path,"name":basename(path),"builtin":builtins.contains(path),
                          "requested":requested.contains(path)}),
        );
        if let Some(source) = &file.file_descriptor_proto().source_code_info {
            let mut entries = HashMap::new();
            for location in &source.location {
                let comment = [location.leading_comments(), location.trailing_comments()]
                    .into_iter()
                    .flat_map(str::lines)
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join("\n");
                if !comment.is_empty() {
                    entries.insert(location.path.clone(), comment);
                }
            }
            comments.insert(path.to_owned(), entries);
        }
    }
    let comment = |file: &str, path: &[i32]| {
        comments
            .get(file)
            .and_then(|items| items.get(path))
            .map_or("", String::as_str)
    };
    let mut method_count = 0;
    for service in pool.services() {
        let file = service.parent_file();
        let full = service.full_name();
        let methods: Vec<_> = service.methods().map(|method| {
            json!({"name":method.name(),"fullName":method.full_name(),"service":full,
                   "path":method_path(&method),"kind":method_kind(&method),
                   "requestStream":method.is_client_streaming(),"responseStream":method.is_server_streaming(),
                   "requestType":method.input().full_name(),"responseType":method.output().full_name(),
                   "comment":comment(file.name(),method.path())})
        }).collect();
        method_count += methods.len();
        packages.insert(service.package_name().to_string());
        services.push(
            json!({"name":service.name(),"fullName":full,"package":service.package_name(),
            "file":file.name(),"comment":comment(file.name(),service.path()),"methods":methods}),
        );
    }
    for message in pool.all_messages().filter(|m| !m.is_map_entry()) {
        let file = message.parent_file();
        let oneofs: Vec<_> = message
            .oneofs()
            .map(|oneof| {
                let names: Vec<_> = oneof.fields().map(|f| f.name().to_owned()).collect();
                json!({"name":oneof.name(),"fields":names})
            })
            .collect();
        let fields: Vec<_> = message
            .fields()
            .map(|f| {
                let doc = comment(file.name(), f.path());
                describe_field(f, doc)
            })
            .collect();
        let nested: Vec<_> = message
            .child_messages()
            .filter(|m| !m.is_map_entry())
            .map(|m| m.full_name().to_owned())
            .collect();
        let nested_enums: Vec<_> = message
            .child_enums()
            .map(|e| e.full_name().to_owned())
            .collect();
        let parent = message.parent_message();
        packages.insert(message.package_name().to_owned());
        messages.push(json!({"name":message.name(),"fullName":message.full_name(),"package":message.package_name(),
            "parentType":parent.as_ref().map_or("",|p|p.full_name()),"file":file.name(),
            "comment":comment(file.name(),message.path()),"oneofs":oneofs,"fields":fields,
            "nestedMessages":nested,"nestedEnums":nested_enums}));
    }
    for desc in pool.all_enums() {
        let file = desc.parent_file();
        let parent = desc.parent_message();
        packages.insert(desc.package_name().to_owned());
        let values: Vec<_> = desc
            .enum_descriptor_proto()
            .value
            .iter()
            .map(|v| json!({"name":v.name(),"value":v.number()}))
            .collect();
        enums.push(
            json!({"name":desc.name(),"fullName":desc.full_name(),"package":desc.package_name(),
            "parentType":parent.as_ref().map_or("",|p|p.full_name()),"file":file.name(),
            "comment":comment(file.name(),desc.path()),"values":values}),
        );
    }
    for entries in [&mut services, &mut messages, &mut enums] {
        entries.sort_by(|a, b| compare_names(text(&a["fullName"]), text(&b["fullName"])));
    }
    let mut catalog = json!({
        "requestedFiles": meta.requested_files,
        "includeDirs": meta.include_dirs,
        "compiledAt": meta.compiled_at,
        "packages": packages,
        "summary": {
            "fileCount": files.len(),
            "serviceCount": services.len(),
            "methodCount": method_count,
            "messageCount": messages.len(),
            "enumCount": enums.len()
        }
    });
    catalog["files"] = Value::Array(files);
    catalog["services"] = Value::Array(services);
    catalog["messages"] = Value::Array(messages);
    catalog["enums"] = Value::Array(enums);
    catalog
}

fn field_type(field: &Value) -> String {
    let base = if field["resolvedType"] == "" {
        text(&field["type"])
    } else {
        text(&field["resolvedType"])
    };
    match text(&field["rule"]) {
        "map" => format!("map<{}, {base}>", text(&field["keyType"])),
        "repeated" => format!("repeated {base}"),
        _ => base.to_owned(),
    }
}

#[derive(Debug, Default)]
pub(super) struct Tree {
    children: HashMap<String, Vec<Value>>,
    parents: HashMap<String, (String, usize)>,
}

impl Tree {
    fn add(&mut self, parent: &str, node: Value) {
        let children = self.children.entry(parent.to_owned()).or_default();
        self.parents.insert(
            text(&node["key"]).to_owned(),
            (parent.into(), children.len()),
        );
        children.push(node);
    }

    fn build(catalog: &Value) -> Self {
        let mut tree = Self::default();
        let packages = list(&catalog["packages"]);
        let fallback = [json!("")];
        for pkg in if packages.is_empty() {
            &fallback
        } else {
            packages
        } {
            let pkg = text(pkg);
            tree.add(
                "",
                json!({"kind":"package","key":format!("pkg:{pkg}"),"fullName":pkg,
                "title":if pkg.is_empty(){"(默认包)"}else{pkg},"isLeaf":false}),
            );
        }
        for (group, prefix, kind, items, unit) in [
            ("services", "svc", "service", "methods", "方法"),
            ("messages", "msg", "message", "fields", "字段"),
            ("enums", "enum", "enum", "values", "值"),
        ] {
            let mut sorted: Vec<_> = list(&catalog[group]).iter().collect();
            if kind == "message" {
                sorted.sort_by_key(|entry| text(&entry["fullName"]).len());
            }
            for entry in sorted {
                let name = text(&entry["fullName"]);
                let key = format!("{prefix}:{name}");
                let parent = match text(&entry["parentType"]) {
                    "" => format!("pkg:{}", text(&entry["package"])),
                    owner => format!("msg:{owner}"),
                };
                let count = list(&entry[items]).len();
                let leaf = count == 0
                    && list(&entry["nestedMessages"]).is_empty()
                    && list(&entry["nestedEnums"]).is_empty();
                tree.add(&parent,json!({"key":key,"kind":kind,"fullName":name,"title":entry["name"],
                    "meta":format!("{count} 个{unit}"),"file":basename(text(&entry["file"])),"isLeaf":leaf}));
                for method in list(&entry["methods"]) {
                    let full = text(&method["fullName"]);
                    tree.add(&key,json!({"kind":"method","key":format!("method:{full}"),
                        "title":method["name"],"fullName":full,"methodKind":method["kind"],"isLeaf":true,
                        "meta":format!("{} → {}",text(&method["requestType"]),text(&method["responseType"]))}));
                }
                for variant in list(&entry["values"]) {
                    let variant_name = text(&variant["name"]);
                    tree.add(&key,json!({"kind":"enum-value","key":format!("enumval:{name}#{variant_name}"),
                        "title":variant_name,"fullName":format!("{name}.{variant_name}"),"isLeaf":true,
                        "meta":format!("= {}",variant["value"])}));
                }
            }
        }
        // Nested messages and enums always precede the parent message's fields.
        for message in list(&catalog["messages"]) {
            let name = text(&message["fullName"]);
            let key = format!("msg:{name}");
            for field in list(&message["fields"]) {
                let field_name = text(&field["name"]);
                tree.add(
                    &key,
                    json!({"kind":"field","key":format!("field:{name}#{field_name}"),
                    "title":field_name,"fullName":format!("{name}.{field_name}"),"isLeaf":true,
                    "fieldKind":field["resolvedKind"],"oneof":field["oneof"],
                    "meta":format!("= {} · {}",field["id"],field_type(field))}),
                );
            }
        }
        tree
    }

    fn node(&self, key: &str) -> Option<&Value> {
        let (parent, i) = self.parents.get(key)?;
        self.children.get(parent)?.get(*i)
    }

    fn ancestors(&self, key: &str) -> Vec<&str> {
        let mut path = Vec::new();
        let mut entry = self.parents.get(key);
        while let Some((parent, _)) = entry {
            if parent.is_empty() {
                break;
            }
            path.push(parent.as_str());
            entry = self.parents.get(parent);
        }
        path.reverse();
        path
    }
}

fn member(items: &Value, name: &str) -> Value {
    list(items)
        .iter()
        .find(|v| v["name"] == name)
        .cloned()
        .unwrap_or_default()
}

impl Registry {
    fn tree(&self) -> &Tree {
        self.tree.get_or_init(|| Tree::build(&self.catalog))
    }

    pub fn tree_children(&self, parent_key: &str) -> Value {
        self.tree()
            .children
            .get(parent_key)
            .map_or_else(|| json!([]), |list| Value::Array(list.clone()))
    }

    pub fn tree_node(&self, key_or_name: &str) -> Result<Value> {
        let tree = self.tree();
        let node = tree
            .node(key_or_name)
            .or_else(|| {
                let full = key_or_name.trim_start_matches('.');
                ["svc", "msg", "enum", "method"]
                    .iter()
                    .find_map(|prefix| tree.node(&format!("{prefix}:{full}")))
            })
            .ok_or_else(|| anyhow!("节点不存在: {key_or_name}"))?;
        let key = text(&node["key"]);
        let name = text(&node["fullName"]);
        let (parent, child) = name.rsplit_once('.').unwrap_or(("", name));
        let entry = |group: &str, name: &str| {
            let items = list(&self.catalog[group]);
            items
                .binary_search_by(|item| compare_names(text(&item["fullName"]), name))
                .map_or(&Value::Null, |i| &items[i])
        };
        let detail = match text(&node["kind"]) {
            "service" => entry("services", name).clone(),
            "message" => entry("messages", name).clone(),
            "enum" => entry("enums", name).clone(),
            "method" => member(&entry("services", parent)["methods"], child),
            "field" => {
                let mut field = member(&entry("messages", parent)["fields"], child);
                field["message"] = json!(parent);
                field["typeText"] = json!(field_type(&field));
                field
            }
            "enum-value" => {
                let mut variant = member(&entry("enums", parent)["values"], child);
                variant["enum"] = json!(parent);
                variant
            }
            _ => json!({"name":name}),
        };
        Ok(json!({"node":node,"detail":detail,"treePath":tree.ancestors(key)}))
    }
}
