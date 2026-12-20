//! YANG Push compares successive datastore selections, identifying list
//! entries by their model keys even if siblings have changed order.
use super::{escape, raw_text, Document, Node, MOCK};
use std::{collections::HashMap, fmt::Write};

#[derive(Clone, Debug)]
pub(crate) struct Change {
    pub operation: &'static str,
    target: String,
    content: Option<String>,
}

fn component(key: &str) -> String {
    let mut segment = String::new();
    for &b in key.as_bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            segment.push(b as char);
        } else {
            write!(segment, "%{b:02X}").unwrap();
        }
    }
    segment
}

fn segment(node: Node<'_, '_>) -> String {
    let name = node.tag_name().name();
    if name != "interface" {
        return name.to_owned();
    }
    let key = node
        .children()
        .find(|c| c.has_tag_name("name"))
        .map(raw_text)
        .unwrap_or_default();
    format!("{name}={}", component(&key))
}

fn serialize(node: Node<'_, '_>, top: bool, out: &mut String) {
    let name = node.tag_name().name();
    write!(out, "<{name}").unwrap();
    if top {
        write!(out, r#" xmlns="{MOCK}""#).unwrap();
    }
    out.push('>');
    if node.first_element_child().is_some() {
        for child in node.children().filter(Node::is_element) {
            serialize(child, false, out);
        }
    } else {
        out.push_str(&escape(&raw_text(node)));
    }
    write!(out, "</{name}>").unwrap();
}

fn compare(previous: Node<'_, '_>, current: Node<'_, '_>, parent: &str, changes: &mut Vec<Change>) {
    // Match the selection's document order: old siblings, then new entries.
    let mut order = Vec::new();
    let mut siblings = HashMap::new();
    for (i, node) in [previous, current].iter().enumerate() {
        for child in node.children().filter(Node::is_element) {
            let key = segment(child);
            siblings.entry(key.clone()).or_insert_with(|| {
                order.push(key);
                [None, None]
            })[i] = Some(child);
        }
    }
    for key in order {
        let target = if parent.is_empty() {
            format!("/netnexus-mock-device:{key}")
        } else {
            format!("{parent}/{key}")
        };
        let pair = siblings[&key];
        let operation = match pair {
            [None, Some(_)] => "create",
            [Some(_), None] => "delete",
            [Some(a), Some(b)] => match (a.first_element_child(), b.first_element_child()) {
                (Some(_), Some(_)) => {
                    compare(a, b, &target, changes);
                    continue;
                }
                (None, None) if raw_text(a) == raw_text(b) => continue,
                _ => "replace",
            },
            _ => unreachable!(),
        };
        let content = pair[1].map(|node| {
            let mut markup = String::new();
            serialize(node, true, &mut markup);
            markup
        });
        changes.push(Change {
            target,
            operation,
            content,
        });
    }
}

pub(crate) fn diff(old: &str, new: &str) -> Vec<Change> {
    let mut changes = Vec::new();
    if old == new {
        return changes;
    }
    let a = format!("<data>{old}</data>");
    let b = format!("<data>{new}</data>");
    if let (Ok(a), Ok(b)) = (Document::parse(&a), Document::parse(&b)) {
        compare(a.root_element(), b.root_element(), "", &mut changes);
    }
    changes
}

pub(crate) fn edits(changes: &[Change]) -> String {
    let mut out = String::new();
    for (index, change) in changes.iter().enumerate() {
        write!(
            out,
            "<edit><edit-id>edit-{}</edit-id><operation>{}</operation><target>{}</target>",
            index + 1,
            change.operation,
            escape(&change.target)
        )
        .unwrap();
        if let Some(value) = &change.content {
            write!(out, "<value>{value}</value>").unwrap();
        }
        out.push_str("</edit>");
    }
    out
}
