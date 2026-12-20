//! Validate only the YANG instance carried by a NETCONF request. XML from the
//! editor is left unchanged; all diagnostics refer back to its UTF-16 offsets.
use super::{
    device::{Catalog, Selection},
    inputs::Inputs,
    items, native,
    repository::{Module, Workspace},
    string,
};
use anyhow::{ensure, Context, Result};
use roxmltree::{Document, Node};
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, VecDeque},
    path::{Path, PathBuf},
};

#[cfg(test)]
mod ci_rpc_scope;

const BASE: &str = "urn:ietf:params:xml:ns:netconf:base:1.0";
const ACTION: &str = "urn:ietf:params:xml:ns:yang:1";
const MAX_RPC_BYTES: usize = 8 * 1024 * 1024;

fn skipped(operation: &str, reason: &str) -> Value {
    json!({"operation":operation,"engine":"libyang","valid":true,"diagnostics":[],"authoritative":true,
        "performed":false,"validationType":null,"skippedReason":reason})
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| n.has_tag_name((BASE, name)))
}

fn preserve_lines(text: &str, output: &mut String) {
    output.extend(text.chars().filter(|&c| c == '\n'));
}

fn payload(xml: &str, nodes: &[Node<'_, '_>]) -> Result<String> {
    let mut out = String::with_capacity(xml.len());
    let mut cursor = 0;
    for node in nodes {
        let range = node.range();
        preserve_lines(&xml[cursor..range.start], &mut out);
        let raw = &xml[range.clone()];
        let name_end = raw
            .find(|c: char| c.is_whitespace() || matches!(c, '>' | '/'))
            .context("YANG XML 节点无效")?;
        let mut quote = None;
        let end = raw
            .char_indices()
            .find_map(|(i, c)| {
                if quote == Some(c) {
                    quote = None;
                } else if quote.is_none() {
                    if matches!(c, '\'' | '"') {
                        quote = Some(c);
                    } else if c == '>' {
                        return Some(i);
                    }
                }
                None
            })
            .context("YANG XML 节点未闭合")?;
        // Standalone roots need the in-scope namespace bindings of the
        // envelope. Namespace declarations aren't regular XML attributes.
        out.push_str(&raw[..name_end]);
        for ns in node.namespaces().filter(|n| n.name() != Some("xml")) {
            out.push_str(" xmlns");
            if let Some(prefix) = ns.name() {
                out.push(':');
                out.push_str(prefix);
            }
            out.push_str("=\"");
            out.push_str(
                &ns.uri()
                    .replace('&', "&amp;")
                    .replace('"', "&quot;")
                    .replace('<', "&lt;"),
            );
            out.push('"');
        }
        let mut last = range.start + name_end;
        for attr in node.attributes().filter(|a| a.namespace() != Some(BASE)) {
            let r = attr.range();
            preserve_lines(&xml[last..r.start], &mut out);
            out.push(' ');
            out.push_str(&xml[r.clone()]);
            last = r.end;
        }
        preserve_lines(&xml[last..range.start + end], &mut out);
        if raw[..end].ends_with('/') {
            out.push('/');
        }
        cursor = range.start + end;
        for nested in node.descendants().skip(1).filter(Node::is_element) {
            for attr in nested.attributes().filter(|a| a.namespace() == Some(BASE)) {
                let r = attr.range();
                out.push_str(&xml[cursor..r.start]);
                preserve_lines(&xml[r.clone()], &mut out);
                cursor = r.end;
            }
        }
        out.push_str(&xml[cursor..range.end]);
        cursor = range.end;
    }
    Ok(out)
}

fn diagnostic_line(message: &str) -> Option<usize> {
    let (_, suffix) = message.trim_end().strip_suffix(')')?.rsplit_once('(')?;
    let marker = suffix.to_ascii_lowercase();
    let line = marker.strip_prefix("line")?.trim_start();
    let line = line.strip_prefix("number").unwrap_or(line).trim_start();
    line.strip_prefix(':').unwrap_or(line).trim().parse().ok()
}

fn diagnostic(xml: &str, error: &Value, fallback: usize) -> Value {
    let message = string(&error["message"]);
    let invalid = message
        .split_once("value \"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(v, _)| v)
        .filter(|s| !s.is_empty());
    let expected = diagnostic_line(message)
        .or_else(|| error["line"].as_u64().map(|n| n as usize))
        .filter(|n| *n > 0)
        .unwrap_or(fallback);
    let mut line_start = 0;
    let mut loc = None;
    let mut distance = usize::MAX;
    for (i, line) in xml.split_inclusive('\n').enumerate() {
        if let Some(pos) = invalid.and_then(|v| line.find(v)) {
            let diff = (i + 1).abs_diff(expected);
            if diff < distance {
                loc = Some((line_start, pos, i + 1));
                distance = diff;
            }
        } else if i + 1 == expected && loc.is_none() {
            loc = Some((line_start, line.len() - line.trim_start().len(), i + 1));
        }
        line_start += line.len();
    }
    let (start, pos, line) = loc.unwrap_or((0, 0, 1));
    let index = start + pos;
    let length = invalid
        .filter(|v| xml[index..].starts_with(v))
        .map_or(1, |v| v.encode_utf16().count());
    let translated = if message.contains("boolean value") {
        format!(
            "YANG boolean 值不合法：“{}”，只允许 true 或 false",
            invalid.unwrap_or_default()
        )
    } else {
        format!("YANG 校验失败：{message}")
    };
    json!({"severity":"error","code":error["code"].as_str().unwrap_or("LIBYANG_DATA"),
        "message":translated,"rawMessage":message,"engine":"libyang","authoritative":true,
        "dataPath":error["dataPath"].as_str().unwrap_or_default(),"line":line,
        "column":xml[start..index].encode_utf16().count()+1,
        "index":xml[..index].encode_utf16().count(),"length":length})
}

fn owner(m: &Module) -> &str {
    if m.submodule() {
        string(&m.metadata["belongsTo"])
    } else {
        m.name()
    }
}

// A deviation targeting an augmented path belongs to the module of the
// terminal segment, not necessarily the module of its datastore root.
fn targets(m: &Module, targets: &[&Module]) -> bool {
    items(&m.metadata["deviations"]).iter().any(|d| {
        let last = string(&d["target"]).rsplit('/').next().unwrap_or_default();
        let prefix = last.split_once(':').map(|(prefix, _)| prefix);
        let import = items(&m.metadata["imports"])
            .iter()
            .find(|imp| prefix == imp["prefix"].as_str());
        let name = import.map_or_else(|| owner(m), |imp| string(&imp["name"]));
        let revision = import.map_or("", |imp| string(&imp["revisionDate"]));
        targets.iter().any(|target| {
            target.name() == name && (revision.is_empty() || target.revision() == revision)
        })
    })
}

impl Workspace {
    pub fn validate_rpc(&self, directory: &Path, xml: &str) -> Result<Value> {
        self.validate_rpc_with(directory, xml, native::validate)
    }

    fn validate_rpc_with(
        &self,
        directory: &Path,
        xml: &str,
        validate: impl FnOnce(
            &[PathBuf],
            &[PathBuf],
            &[String],
            &[PathBuf],
            &str,
            &str,
        ) -> Result<Value>,
    ) -> Result<Value> {
        ensure!(xml.len() <= MAX_RPC_BYTES, "RPC 超过 8 MiB 验证限制");
        let doc = Document::parse(xml).context("NETCONF RPC XML 格式无效")?;
        let rpc = doc.root_element();
        if !rpc.has_tag_name((BASE, "rpc")) {
            return Ok(skipped("", "not-netconf-rpc"));
        }
        let Some(op) = rpc.children().find(Node::is_element) else {
            return Ok(skipped("", "missing-operation"));
        };
        let operation = op.tag_name().name();
        let (kind, nodes): (_, Vec<_>) = match (op.tag_name().namespace(), operation) {
            (Some(BASE), "edit-config" | "copy-config" | "validate") => {
                let parent = if operation == "edit-config" {
                    Some(op)
                } else {
                    child(op, "source")
                };
                let config = parent.and_then(|n| child(n, "config"));
                (
                    "edit",
                    config
                        .into_iter()
                        .flat_map(|n| n.children().filter(Node::is_element))
                        .collect(),
                )
            }
            (Some(BASE | ACTION), "action") => {
                ("rpc", op.children().filter(Node::is_element).collect())
            }
            (Some(BASE), _) => return Ok(skipped(operation, "no-yang-instance-data")),
            _ => ("rpc", vec![op]),
        };
        if nodes.is_empty() {
            return Ok(skipped(operation, "no-yang-instance-data"));
        }
        // Match the editor's breadth-first namespace order. The first seed
        // owns the empty feature list when no configured feature is in scope.
        let mut namespaces = Vec::new();
        let mut seen = BTreeSet::new();
        let mut pending = VecDeque::from(nodes.clone());
        while let Some(node) = pending.pop_front() {
            if let Some(ns) = node.tag_name().namespace() {
                if ns != BASE && seen.insert(ns) {
                    namespaces.push(ns);
                }
            }
            pending.extend(node.children().filter(Node::is_element));
        }
        ensure!(!namespaces.is_empty(), "RPC 未包含已编译的 YANG 命名空间");
        let selected: Selection = items(&self.compilation["moduleHashes"])
            .iter()
            .map(|h| string(h).to_owned())
            .collect();
        let catalog = Catalog::from_selection(self, Some(&selected));
        let available = catalog.closure(
            items(&self.compilation["schemaModuleHashes"])
                .iter()
                .filter_map(|h| self.modules.get(string(h))),
        );
        let mut roots = Vec::new();
        for namespace in &namespaces {
            let mut matches = available
                .iter()
                .map(|h| &self.modules[h])
                .filter(|m| !m.submodule() && m.metadata["namespace"] == *namespace);
            let entry = matches
                .next()
                .with_context(|| format!("当前 Schema 未编译 YANG 命名空间 {namespace}"))?;
            ensure!(
                matches.next().is_none(),
                "多个已编译模块使用相同命名空间 {namespace}"
            );
            roots.push(entry);
        }
        let base = catalog.closure(roots.iter().copied());
        let targets_in_scope: Vec<_> = base
            .iter()
            .map(|h| &self.modules[h])
            .filter(|m| !m.submodule())
            .collect();
        let deviations: BTreeSet<_> = available
            .iter()
            .map(|h| &self.modules[h])
            .filter(|m| targets(m, &targets_in_scope))
            .map(owner)
            .collect();
        roots.extend(
            available
                .iter()
                .map(|h| &self.modules[h])
                .filter(|m| !m.submodule() && deviations.contains(m.name())),
        );
        let scope = catalog.closure(roots.iter().copied());
        let inputs = Inputs::new(
            directory,
            self,
            &scope,
            &self.compilation["schemaCompiler"]["features"],
        )?;
        inputs.require_available()?;
        let schemas: Vec<_> = self
            .import_order
            .iter()
            .filter(|h| scope.contains(*h))
            .map(|h| &self.modules[h])
            .filter(|m| !m.submodule())
            .collect();
        let features = inputs.scoped_features(self, &scope, roots[0]);
        let result = validate(
            &inputs.paths(&schemas)?,
            &inputs.search(),
            &features,
            &[],
            kind,
            &payload(xml, &nodes)?,
        )?;
        let fallback = doc.text_pos_at(nodes[0].range().start).row as usize;
        let mut diagnostics: Vec<_> = items(&result["diagnostics"])
            .iter()
            .filter(|d| d["severity"] == "error")
            .map(|d| diagnostic(xml, d, fallback))
            .collect();
        diagnostics.dedup();
        let modules: Vec<_> = schemas
            .iter()
            .map(|m| {
                json!({"name":m.name(),"revision":m.revision(),
            "namespace":m.metadata["namespace"],"deviation":deviations.contains(m.name())})
            })
            .collect();
        Ok(
            json!({"valid":result["valid"]==true && diagnostics.is_empty(),"diagnostics":diagnostics,
            "engine":"libyang","authoritative":true,"performed":true,"operation":operation,
            "validationType":kind,"namespaces":namespaces,"modules":modules,"skippedReason":""}),
        )
    }
}
