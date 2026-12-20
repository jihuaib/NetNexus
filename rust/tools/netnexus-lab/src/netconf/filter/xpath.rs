use super::{
    datastore, invalid, raw_text, Node, Pattern, Plan, RpcError, RpcResult, MAX_NESTED_TAGS,
};

#[derive(Debug, Clone)]
struct Name {
    local: String,
    ns: String,
    any: bool,
}

fn identifier(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

impl Name {
    fn matches(&self, node: Node<'_, '_>) -> bool {
        let actual = node.tag_name();
        (self.local == "*" || self.local == actual.name())
            && (self.any || self.ns == actual.namespace().unwrap_or_default())
    }
}
#[derive(Debug, Clone)]
enum Predicate {
    SelfText(String),
    Child(Name, String),
}
#[derive(Debug, Clone)]
pub(super) struct Stream {
    path: Vec<Name>,
    descendant: bool,
    predicate: Option<Predicate>,
}

impl Stream {
    pub(super) fn matches(&self, root: Node<'_, '_>) -> bool {
        root.descendants().filter(Node::is_element).any(|node| {
            let mut parents = node.ancestors().filter(Node::is_element);
            if !self
                .path
                .iter()
                .rev()
                .all(|name| parents.next().is_some_and(|n| name.matches(n)))
            {
                return false;
            }
            if !self.descendant && parents.next().is_some() {
                return false;
            }
            match &self.predicate {
                None => true,
                Some(Predicate::SelfText(t)) => raw_text(node) == *t,
                Some(Predicate::Child(name, t)) => node
                    .children()
                    .any(|n| n.is_element() && name.matches(n) && raw_text(n) == *t),
            }
        })
    }
}

pub(super) fn compile(node: Node<'_, '_>, expr: &str, data: bool, legacy: bool) -> RpcResult<Plan> {
    let modules = datastore::implemented_namespaces();
    let name = |s: &str| -> RpcResult<Name> {
        let (prefix, local) = s.split_once(':').map_or((None, s), |(p, n)| (Some(p), n));
        if (local != "*" && !identifier(local)) || prefix.is_some_and(|p| !identifier(p)) {
            return Err(invalid(format!("unsupported XPath name: {s}")));
        }
        let ns = if let Some(prefix) = prefix {
            node.lookup_namespace_uri(Some(prefix))
                .or_else(|| {
                    modules
                        .iter()
                        .find(|(n, _)| !legacy && n == prefix)
                        .map(|(_, ns)| ns.as_str())
                })
                .ok_or_else(|| invalid(format!("XPath prefix is not declared: {prefix}")))?
        } else {
            ""
        };
        Ok(Name {
            local: local.into(),
            ns: ns.into(),
            any: local == "*" && prefix.is_none(),
        })
    };
    if matches!(expr, "." | "/*") || (!data && expr == "//*") {
        return Ok(Plan::All);
    }
    if data {
        if expr.is_empty() {
            return Err(invalid("datastore-xpath-filter is required"));
        }
        if !expr.starts_with('/')
            || expr.starts_with("//")
            || expr.contains(['(', ')', '[', ']', '|', '@'])
        {
            return Err(invalid(
                "the mock supports simple absolute datastore XPath filters",
            ));
        }
        let path = expr
            .split('/')
            .filter(|s| !s.is_empty())
            .map(name)
            .take(MAX_NESTED_TAGS + 1)
            .collect::<RpcResult<Vec<_>>>()?;
        if path.len() > MAX_NESTED_TAGS {
            return Err(invalid("Maximum nested tags exceeded"));
        }
        if path.is_empty()
            || path
                .iter()
                .any(|part| part.local == "*" || !modules.iter().any(|(_, ns)| ns == &part.ns))
        {
            return Err(invalid(
                "the mock datastore XPath must select nodes from an implemented module",
            ));
        }
        let mut branches = Vec::new();
        for step in path.into_iter().rev() {
            branches = vec![Pattern {
                name: step.local,
                ns: step.ns,
                children: branches,
                ..Pattern::default()
            }];
        }
        return Ok(Plan::Subtree(branches));
    }
    if expr.is_empty() {
        return Err(RpcError::new(
            "missing-attribute",
            "XPath filter select is required",
        ));
    }
    let descendant = expr.starts_with("//");
    let body = expr
        .strip_prefix(if descendant { "//" } else { "/" })
        .ok_or_else(|| invalid("the mock supports absolute XPath notification filters"))?;
    let (path, condition) = if let Some((path, condition)) = body
        .strip_suffix(']')
        .and_then(|s| s.split_once('['))
        .filter(|(_, s)| !s.is_empty() && !s.contains(']'))
    {
        (path, Some(condition.trim()).filter(|s| !s.is_empty()))
    } else {
        (body, None)
    };
    if path.is_empty() || path.contains(['(', ')', '[', ']', '|']) {
        return Err(invalid(
            "unsupported XPath expression for the mock notification stream",
        ));
    }
    let path = path.split('/').map(name).collect::<RpcResult<Vec<_>>>()?;
    let predicate = if let Some(expr) = condition {
        let bad = || invalid("unsupported XPath predicate for the mock notification stream");
        let (key, val) = expr.split_once('=').ok_or_else(bad)?;
        let val = val.trim();
        let quote = val
            .chars()
            .next()
            .filter(|c| matches!(c, '\'' | '"'))
            .ok_or_else(bad)?;
        let expected = val
            .strip_prefix(quote)
            .and_then(|s| s.strip_suffix(quote))
            .ok_or_else(bad)?;
        Some(match key.trim() {
            "." | "text()" => Predicate::SelfText(expected.into()),
            key if !key.contains('*') => Predicate::Child(name(key)?, expected.into()),
            _ => return Err(bad()),
        })
    } else {
        None
    };
    Ok(Plan::Stream(Stream {
        path,
        descendant,
        predicate,
    }))
}
