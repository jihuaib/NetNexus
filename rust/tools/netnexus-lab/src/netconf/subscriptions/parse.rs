//! Input validation shared by RFC 5277, RFC 8639 and RFC 8641 operations.
use super::{
    child, datastore, escape, filter::Filter, text, EventTime, RpcError, RpcResult, Store, Trigger,
    DATASTORES, NOTIFICATION, PUSH, SN,
};
use chrono::DateTime;
use roxmltree::Node;

pub(super) const FILTER_ERROR: &str = "ietf-subscribed-notifications:filter-unsupported";
const STREAM_FILTERS: &[&str] = &[
    "stream-filter-name",
    "stream-subtree-filter",
    "stream-xpath-filter",
];
const DATA_FILTERS: &[&str] = &[
    "selection-filter-ref",
    "datastore-subtree-filter",
    "datastore-xpath-filter",
];

pub(super) fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new("invalid-value", message)
}

pub(super) fn missing(message: impl Into<String>) -> RpcError {
    RpcError::new("missing-element", message)
}

pub(super) fn unsupported(message: impl Into<String>) -> RpcError {
    RpcError::new("operation-not-supported", message)
}

pub(super) fn count(node: Node<'_, '_>, key: &str) -> usize {
    node.children()
        .filter(|n| n.is_element() && n.tag_name().name() == key)
        .count()
}

pub(super) fn stream_filter(node: Node<'_, '_>) -> bool {
    STREAM_FILTERS.iter().any(|key| child(node, key).is_some())
}

pub(super) fn datastore_policy(node: Node<'_, '_>) -> bool {
    DATA_FILTERS
        .iter()
        .chain(["periodic", "on-change"].iter())
        .any(|name| child(node, name).is_some())
}

fn bad_namespace(node: Node<'_, '_>, message: String) -> RpcError {
    let mut err = RpcError::new("unknown-namespace", message).protocol();
    if node.tag_name().name() != "resync-subscription" {
        err = err.info(format!(
            "<bad-element>{}</bad-element><bad-namespace>{}</bad-namespace>",
            escape(node.tag_name().name()),
            escape(node.tag_name().namespace().unwrap_or(""))
        ));
    }
    err
}

pub(super) fn namespaces(op: Node<'_, '_>) -> RpcResult<()> {
    let name = op.tag_name().name();
    let (required, label) = match name {
        "create-subscription" => (NOTIFICATION, "NETCONF notification"),
        "resync-subscription" => (PUSH, "ietf-yang-push"),
        _ => (SN, "ietf-subscribed-notifications"),
    };
    if op.tag_name().namespace() != Some(required) {
        return Err(bad_namespace(
            op,
            format!("{name} must use the {label} namespace"),
        ));
    }
    if required == NOTIFICATION {
        return Ok(());
    }
    if !datastore::models_available() {
        return Err(unsupported(if required == PUSH {
            "ietf-yang-push is unavailable"
        } else {
            "modern subscription YANG modules are unavailable"
        }));
    }
    let establishing = name == "establish-subscription";
    let policy = establishing || name == "modify-subscription";
    for input in op.children().filter(Node::is_element) {
        let key = input.tag_name().name();
        let expected = match key {
            "id" if !establishing => required,
            "stream" | "replay-start-time" | "dscp" | "weighting" | "dependency" | "encoding"
                if establishing =>
            {
                SN
            }
            "stop-time" if policy => SN,
            "periodic" | "on-change" | "datastore" if policy => PUSH,
            k if policy && STREAM_FILTERS.contains(&k) => SN,
            k if policy && DATA_FILTERS.contains(&k) => PUSH,
            _ => {
                return Err(RpcError::new(
                    "unknown-element",
                    format!("unexpected {name} input: {key}"),
                )
                .protocol()
                .info(format!("<bad-element>{}</bad-element>", escape(key))))
            }
        };
        if input.tag_name().namespace() != Some(expected) {
            return Err(bad_namespace(
                input,
                format!("{key} uses an unexpected namespace"),
            ));
        }
    }
    Ok(())
}

pub(super) fn time(op: Node<'_, '_>, key: &str) -> RpcResult<Option<EventTime>> {
    if child(op, key).is_none() {
        return Ok(None);
    }
    let value = text(op, key);
    if !value.contains('T') || value.ends_with('z') {
        return Err(invalid(format!("{key} must be an RFC 3339 date-time")));
    }
    let date = DateTime::parse_from_rfc3339(value)
        .map_err(|_| invalid(format!("{key} must be a valid RFC 3339 date-time")))?;
    Ok(Some(EventTime {
        value: value.to_owned(),
        timestamp: date.timestamp_millis(),
    }))
}

pub(super) fn stop(op: Node<'_, '_>, now: i64) -> RpcResult<Option<EventTime>> {
    if count(op, "stop-time") > 1 {
        return Err(invalid("stop-time may appear at most once"));
    }
    let stop = time(op, "stop-time")?;
    if stop.as_ref().is_some_and(|t| t.timestamp <= now) {
        return Err(invalid("stop-time must be later than the current time"));
    }
    Ok(stop)
}

fn uint(node: Node<'_, '_>, key: &str) -> RpcResult<u32> {
    let value = text(node, key);
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid(format!("{key} must be an unsigned integer")));
    }
    value
        .parse()
        .map_err(|_| invalid(format!("{key} must be between 0 and {}", u32::MAX)))
}

pub(super) fn id(op: Node<'_, '_>) -> RpcResult<u32> {
    if count(op, "id") != 1 {
        return Err(missing("subscription id is required exactly once"));
    }
    uint(op, "id")
}

fn identifier(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

pub(super) fn target(op: Node<'_, '_>, store: &Store) -> RpcResult<Option<String>> {
    if count(op, "datastore") > 1 {
        return Err(invalid("datastore may appear at most once"));
    }
    let Some(node) = child(op, "datastore") else {
        return Ok(None);
    };
    let (prefix, name) = text(op, "datastore")
        .split_once(':')
        .filter(|(prefix, name)| identifier(prefix) && identifier(name))
        .ok_or_else(|| invalid("datastore must be a prefixed ietf-datastores identity"))?;
    if node.lookup_namespace_uri(Some(prefix)) != Some(DATASTORES) {
        return Err(invalid(
            "datastore identity must use the ietf-datastores namespace",
        ));
    }
    if name != "operational" {
        store.render(name, false)?;
    }
    Ok(Some(name.into()))
}

pub(super) fn qos(op: Node<'_, '_>) -> RpcResult<()> {
    if child(op, "dscp").is_some() {
        return Err(
            invalid("the mock cannot apply DSCP marking to subscription traffic")
                .app_tag("ietf-subscribed-notifications:dscp-unavailable"),
        );
    }
    if child(op, "weighting").is_some() || child(op, "dependency").is_some() {
        return Err(unsupported(
            "the mock does not advertise the subscribed-notifications qos feature",
        ));
    }
    if child(op, "encoding").is_some()
        && text(op, "encoding").rsplit(':').next() != Some("encode-xml")
    {
        return Err(
            invalid("the NETCONF mock supports only XML subscription encoding")
                .app_tag("ietf-subscribed-notifications:encoding-unsupported"),
        );
    }
    Ok(())
}

pub(super) fn filter(op: Node<'_, '_>, data: bool) -> RpcResult<Option<Filter>> {
    let keys = if data { DATA_FILTERS } else { STREAM_FILTERS };
    if child(op, keys[0]).is_some() {
        let label = if data { "selection" } else { "stream" };
        return Err(invalid(format!(
            "the mock does not provide configured {label} filters"
        ))
        .app_tag(FILTER_ERROR));
    }
    if count(op, keys[1]) + count(op, keys[2]) > 1 {
        let label = if data {
            "datastore selection"
        } else {
            "stream"
        };
        return Err(
            invalid(format!("only one {label} filter may be supplied")).app_tag(FILTER_ERROR)
        );
    }
    child(op, keys[1])
        .or_else(|| child(op, keys[2]))
        .map(|node| {
            Filter::parse(node, data).map_err(|e| invalid(e.to_string()).app_tag(FILTER_ERROR))
        })
        .transpose()
}

pub(super) fn trigger(op: Node<'_, '_>, existing: Option<&Trigger>) -> RpcResult<Trigger> {
    if count(op, "periodic") + count(op, "on-change") > 1 {
        return Err(invalid("only one YANG-Push update trigger may be supplied"));
    }
    if let Some(node) = child(op, "periodic") {
        if count(node, "period") != 1 {
            return Err(missing("periodic subscriptions require period"));
        }
        let period = uint(node, "period")?;
        if period == 0 {
            let container = format!("{}-datastore-error-info", op.tag_name().name());
            return Err(invalid("the mock cannot schedule a zero-length period")
                .app_tag("ietf-yang-push:period-unsupported")
                .info(format!(r#"<{container} xmlns="{PUSH}"><reason>period-unsupported</reason><period-hint>1</period-hint></{container}>"#)));
        }
        return Ok(Trigger::Periodic {
            period,
            anchor: time(node, "anchor-time")?,
        });
    }
    if let Some(node) = child(op, "on-change") {
        let dampening = if child(node, "dampening-period").is_some() {
            uint(node, "dampening-period")?
        } else {
            0
        };
        let sync = if child(node, "sync-on-start").is_some() {
            if existing.is_some() {
                return Err(invalid(
                    "sync-on-start cannot be modified after establishment",
                ));
            }
            match text(node, "sync-on-start") {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => return Err(invalid("sync-on-start must be true or false")),
            }
        } else {
            !matches!(existing, Some(Trigger::OnChange { sync: false, .. }))
        };
        if child(node, "excluded-change").is_some() {
            return Err(unsupported("the mock does not support excluded-change")
                .app_tag("ietf-yang-push:cant-exclude"));
        }
        return Ok(Trigger::OnChange { dampening, sync });
    }
    existing
        .cloned()
        .ok_or_else(|| missing("YANG-Push subscriptions require an update trigger"))
}

pub(super) fn termination_reason(reason: &str) -> RpcResult<String> {
    let reason = if reason.is_empty() {
        "no-such-subscription"
    } else {
        reason.trim()
    };
    let (prefix, name) = reason.split_once(':').unwrap_or(("sn", reason));
    if !identifier(prefix) || !identifier(name) {
        return Err(invalid(format!(
            "invalid subscription termination reason identity: {reason}"
        )));
    }
    if matches!(prefix, "sn" | "ietf-subscribed-notifications") {
        return Ok(format!("<reason>{name}</reason>"));
    }
    let (prefix, namespace) = if matches!(prefix, "yp" | "ietf-yang-push") {
        ("yp", PUSH.to_owned())
    } else {
        let (_, namespace) = datastore::namespaces()
            .into_iter()
            .find(|(module, _)| module == prefix)
            .ok_or_else(|| {
                invalid(format!(
                    "unknown subscription termination reason module: {prefix}"
                ))
            })?;
        ("reason-module", namespace)
    };
    Ok(format!(
        r#"<reason xmlns:{prefix}="{}">{prefix}:{name}</reason>"#,
        escape(&namespace)
    ))
}
