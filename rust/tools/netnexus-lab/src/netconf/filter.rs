//! NETCONF subtree selection and the absolute XPath subset supported by the
//! device. The compiled selectors own their strings and outlive the SSH RPC.
mod patch;
#[cfg(test)]
mod tests;
mod xpath;
pub(super) use patch::{diff, edits, Change};

use super::{datastore, escape, RpcError, RpcResult, MOCK, SN};
use roxmltree::{Document, Node};
use std::{collections::BTreeMap, fmt::Write};

fn invalid(s: impl Into<String>) -> RpcError {
    RpcError::new("invalid-value", s)
}

// fast-xml-parser's maxNestedTags also applies to the synthetic subtree
// generated for datastore XPath selections. Check before recursive traversal.
const MAX_NESTED_TAGS: usize = 100;

fn raw_text(node: Node<'_, '_>) -> String {
    node.children()
        .filter(Node::is_text)
        .filter_map(|c| c.text())
        .collect()
}

fn value(node: Node<'_, '_>) -> String {
    raw_text(node).trim().into()
}

fn list_key<'a, 'b>(node: Node<'a, 'b>) -> Option<Node<'a, 'b>> {
    let ns = node.tag_name().namespace()?;
    let name = match (ns, node.tag_name().name()) {
        (MOCK, "interface") | (SN, "stream") => "name",
        (SN, "subscription") => "id",
        _ => return None,
    };
    node.children().find(|c| c.has_tag_name((ns, name)))
}

#[derive(Debug, Clone, Default)]
struct Pattern {
    name: String,
    ns: String,
    attrs: Vec<(String, String, String)>,
    text: String,
    children: Vec<Pattern>,
}

impl Pattern {
    fn read(node: Node<'_, '_>, depth: usize) -> RpcResult<Self> {
        if depth > MAX_NESTED_TAGS {
            return Err(invalid("Maximum nested tags exceeded"));
        }
        Ok(Self {
            name: node.tag_name().name().into(),
            ns: node.tag_name().namespace().unwrap_or_default().into(),
            attrs: node
                .attributes()
                .map(|a| {
                    (
                        a.name().into(),
                        a.namespace().unwrap_or_default().into(),
                        a.value().into(),
                    )
                })
                .collect(),
            text: value(node),
            children: node
                .children()
                .filter(Node::is_element)
                .map(|child| Self::read(child, depth + 1))
                .collect::<RpcResult<_>>()?,
        })
    }

    fn content_match(&self) -> bool {
        self.children.is_empty() && !self.text.is_empty()
    }

    fn select(&self, data: Node<'_, '_>) -> Option<Selection> {
        let name = data.tag_name();
        if self.name != name.name()
            || (!self.ns.is_empty() && Some(self.ns.as_str()) != name.namespace())
        {
            return None;
        }
        for (key, ns, val) in &self.attrs {
            if !data.attributes().any(|a| {
                a.name() == key && a.namespace().unwrap_or_default() == ns && a.value() == val
            }) {
                return None;
            }
        }
        if self.children.is_empty() {
            return (self.text.is_empty() || self.text == value(data)).then_some(Selection::Full);
        }
        // Content conditions must all match a sibling. A content-only
        // specification selects the entire parent, including non-key leaves.
        let mut selected = BTreeMap::new();
        let mut structure = false;
        let mut structural_match = false;
        for pattern in &self.children {
            let content = pattern.content_match();
            structure |= !content;
            let mut matched = false;
            for child in data.children().filter(Node::is_element) {
                if let Some(part) = pattern.select(child) {
                    matched = true;
                    merge(&mut selected, child, part);
                }
            }
            if content && !matched {
                return None;
            }
            structural_match |= !content && matched;
        }
        if !structure {
            return Some(Selection::Full);
        }
        if !structural_match {
            return None;
        }
        if let Some(key) = list_key(data) {
            merge(&mut selected, key, Selection::Full);
        }
        Some(Selection::Partial(selected))
    }
}

type Children = BTreeMap<usize, Selection>;
enum Selection {
    Full,
    Partial(Children),
}

fn merge(children: &mut Children, node: Node<'_, '_>, part: Selection) {
    merge_at(children, node.range().start, part);
}
fn merge_at(children: &mut Children, position: usize, part: Selection) {
    match children.get_mut(&position) {
        Some(Selection::Full) => {}
        Some(Selection::Partial(current)) => match part {
            Selection::Partial(other) => {
                for (key, child) in other {
                    merge_at(current, key, child);
                }
            }
            Selection::Full => {
                children.insert(position, Selection::Full);
            }
        },
        None => {
            children.insert(position, part);
        }
    }
}

impl Selection {
    fn render(&self, node: Node<'_, '_>, out: &mut String) {
        let source = node.document().input_text();
        let span = node.range();
        match self {
            Selection::Full => out.push_str(&source[span]),
            Selection::Partial(parts) => {
                // Copy the original tags and attributes. Every partial selection
                // includes at least one matched element from this node.
                let first = node.first_child().unwrap().range().start;
                let last = node.last_child().unwrap().range().end;
                out.push_str(&source[span.start..first]);
                for c in node.children().filter(Node::is_element) {
                    if let Some(part) = parts.get(&c.range().start) {
                        part.render(c, out);
                    }
                }
                out.push_str(&source[last..span.end]);
            }
        }
    }
}

fn select(xml: &str, patterns: &[Pattern]) -> RpcResult<String> {
    if patterns.is_empty() {
        return Ok(String::new());
    }
    let wrapped = format!("<data>{xml}</data>");
    let doc = Document::parse(&wrapped)
        .map_err(|e| invalid(format!("Invalid NETCONF datastore XML: {e}")))?;
    let mut out = String::new();
    for data in doc.root_element().children().filter(Node::is_element) {
        let mut result = Children::new();
        for pattern in patterns {
            if let Some(part) = pattern.select(data) {
                merge(&mut result, data, part);
            }
        }
        if let Some(part) = result.get(&data.range().start) {
            part.render(data, &mut out);
        }
    }
    Ok(out)
}

fn patterns(filter: Node<'_, '_>) -> RpcResult<Vec<Pattern>> {
    filter
        .children()
        .filter(Node::is_element)
        .map(|node| Pattern::read(node, 1))
        .collect()
}

pub(super) fn subtree(xml: &str, filter_node: Option<Node<'_, '_>>) -> RpcResult<String> {
    let Some(node) = filter_node else {
        return Ok(xml.into());
    };
    let kind = node
        .attribute("type")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !kind.is_empty() && kind != "subtree" {
        return Err(RpcError::new(
            "operation-failed",
            format!("Unsupported NETCONF filter type: {kind}"),
        ));
    }
    select(xml, &patterns(node)?)
}

// State can be read in a later session, outside this request's XML namespace
// scope. Preserve inherited declarations as well as the original child XML.
fn standalone(node: Node<'_, '_>) -> String {
    let raw = &node.document().input_text()[node.range()];
    let end = raw
        .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
        .unwrap_or(raw.len());
    let mut out = raw[..end].to_string();
    for ns in node.namespaces() {
        match ns.name() {
            Some(prefix) => write!(out, r#" xmlns:{prefix}="{}""#, escape(ns.uri())).unwrap(),
            None => write!(out, r#" xmlns="{}""#, escape(ns.uri())).unwrap(),
        }
    }
    for a in node.attributes() {
        let name = &node.document().input_text()[a.range_qname()];
        write!(out, r#" {name}="{}""#, escape(a.value())).unwrap();
    }
    if let (Some(first), Some(last)) = (node.first_child(), node.last_child()) {
        out.push('>');
        out.push_str(&node.document().input_text()[first.range().start..last.range().end]);
        write!(out, "</{}>", &raw[1..end]).unwrap();
    } else {
        out.push_str("/>");
    }
    out
}

#[derive(Debug, Clone)]
enum Plan {
    All,
    Subtree(Vec<Pattern>),
    Stream(xpath::Stream),
}

#[derive(Debug, Clone)]
pub(super) struct Filter {
    pub kind: &'static str,
    pub state_xml: String,
    plan: Plan,
}

impl Filter {
    pub fn parse(node: Node<'_, '_>, datastore: bool) -> RpcResult<Self> {
        let legacy = node.tag_name().name() == "filter";
        let kind = if legacy {
            node.attributes()
                .find(|a| a.name() == "type")
                .map_or_else(|| "subtree".into(), |a| a.value().to_ascii_lowercase())
        } else if node.tag_name().name().ends_with("-xpath-filter") {
            "xpath".into()
        } else {
            "subtree".into()
        };
        let (kind, plan) = match kind.as_str() {
            "subtree" | "" => ("subtree", Plan::Subtree(patterns(node)?)),
            "xpath" => {
                let expr = if legacy {
                    node.attributes()
                        .find(|a| a.name() == "select")
                        .map_or(String::new(), |a| a.value().trim().into())
                } else {
                    value(node)
                };
                ("xpath", xpath::compile(node, &expr, datastore, legacy)?)
            }
            _ => {
                return Err(invalid(format!(
                    "unsupported notification filter type: {kind}"
                )))
            }
        };
        Ok(Self {
            kind,
            state_xml: standalone(node),
            plan,
        })
    }

    pub fn apply(&self, xml: &str) -> RpcResult<String> {
        match &self.plan {
            Plan::All => Ok(xml.into()),
            Plan::Subtree(branches) => select(xml, branches),
            Plan::Stream(path) => {
                let doc = Document::parse(xml).map_err(|e| invalid(e.to_string()))?;
                if path.matches(doc.root_element()) {
                    Ok(xml.into())
                } else {
                    Ok(String::new())
                }
            }
        }
    }
}
