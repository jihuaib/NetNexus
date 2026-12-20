//! Publisher state for RFC 5277 and RFC 8639/8641 subscriptions. A single
//! scheduler owns all sessions so disconnect cannot leave detached timers.
mod parse;

use super::{
    child,
    datastore::{self, Store},
    escape,
    filter::{self, Change, Filter},
    log, text, RpcError, RpcResult, MOCK, NOTIFICATION, PUSH, SN,
};
use chrono::{SecondsFormat, Utc};
use parse::{count, invalid, missing, unsupported};
use roxmltree::Node;
use serde_json::{json, Value};
use std::collections::BTreeMap;

const DATASTORES: &str = "urn:ietf:params:xml:ns:yang:ietf-datastores";
const FIRST_DYNAMIC_ID: u32 = 1 << 31;
const READY_DELAY_MS: i64 = 25;
const CENTISECOND_MS: i64 = 10;
const NO_SUBSCRIPTION: &str = "ietf-subscribed-notifications:no-such-subscription";
const CONFLICT: &str = "RFC 5277 and RFC 8639 subscriptions cannot share one NETCONF session";
const OK: &str = "<ok/>";

fn envelope(body: &str) -> String {
    let time = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    format!(
        r#"<notification xmlns="{NOTIFICATION}"><eventTime>{time}</eventTime>{body}</notification>"#
    )
}

#[derive(Clone)]
struct EventTime {
    value: String,
    timestamp: i64,
}

struct Legacy {
    filter: Option<Filter>,
    start: Option<EventTime>,
    stop: Option<EventTime>,
    ready_at: Option<i64>,
}

impl Legacy {
    fn status(&self) -> Value {
        json!({
            "stream":"NETCONF", "filterType":self.filter.as_ref().map(|f| f.kind),
            "startTime":self.start.as_ref().map(|t| &t.value),
            "stopTime":self.stop.as_ref().map(|t| &t.value)
        })
    }
}

#[derive(Clone)]
enum Trigger {
    Stream,
    Periodic {
        period: u32,
        anchor: Option<EventTime>,
    },
    OnChange {
        dampening: u32,
        sync: bool,
    },
}

impl Trigger {
    fn kind(&self) -> Option<&'static str> {
        match self {
            Self::Stream => None,
            Self::Periodic { .. } => Some("periodic"),
            Self::OnChange { .. } => Some("on-change"),
        }
    }

    fn policy(&self) -> String {
        match self {
            Self::Stream => "<stream>NETCONF</stream>".into(),
            Self::Periodic { period, anchor } => {
                let time = anchor
                    .as_ref()
                    .map(|t| format!("<anchor-time>{}</anchor-time>", escape(&t.value)))
                    .unwrap_or_default();
                format!(r#"<periodic xmlns="{PUSH}"><period>{period}</period>{time}</periodic>"#)
            }
            Self::OnChange { dampening, sync } => format!(
                r#"<on-change xmlns="{PUSH}"><dampening-period>{dampening}</dampening-period><sync-on-start>{sync}</sync-on-start></on-change>"#
            ),
        }
    }
}

struct Dynamic {
    sid: u32,
    id: u32,
    datastore: Option<String>,
    trigger: Trigger,
    filter: Option<Filter>,
    stop: Option<EventTime>,
    sent: u64,
    excluded: u64,
    next_update: Option<i64>,
    last_update: Option<i64>,
    observed: Option<String>,
    pending: Vec<Change>,
    operation: String,
    patch: u32,
}

impl Dynamic {
    fn status(&self) -> Value {
        let (period, dampening) = match self.trigger {
            Trigger::Periodic { period, .. } => (Some(period), None),
            Trigger::OnChange { dampening, .. } => (None, Some(dampening)),
            Trigger::Stream => (None, None),
        };
        json!({
            "id":self.id.to_string(),
            "target":if self.datastore.is_some() { "datastore" } else { "stream" },
            "stream":self.datastore.is_none().then_some("NETCONF"),
            "datastore":self.datastore, "filterType":self.filter.as_ref().map(|f| f.kind),
            "trigger":self.trigger.kind(), "period":period, "dampeningPeriod":dampening,
            "stopTime":self.stop.as_ref().map(|t| &t.value)
        })
    }

    fn policy(&self) -> String {
        let target = self
            .datastore
            .as_ref()
            .map(|name| {
                format!(
                    r#"<datastore xmlns="{PUSH}" xmlns:ds="{DATASTORES}">ds:{}</datastore>"#,
                    escape(name)
                )
            })
            .unwrap_or_default();
        let filter = self
            .filter
            .as_ref()
            .map(|f| f.state_xml.as_str())
            .unwrap_or("");
        let trigger = self.trigger.policy();
        let stop = self
            .stop
            .as_ref()
            .map(|t| format!("<stop-time>{}</stop-time>", escape(&t.value)))
            .unwrap_or_default();
        format!("{target}{filter}{trigger}{stop}")
    }

    fn state_xml(&self, username: &str) -> String {
        let id = self.id;
        let policy = self.policy();
        let name = format!("NETCONF session {} ({})", self.sid, escape(username));
        let (sent, excluded) = (self.sent, self.excluded);
        format!(
            "<subscription><id>{id}</id>{policy}<encoding>encode-xml</encoding>\
            <receivers><receiver><name>{name}</name><sent-event-records>{sent}</sent-event-records>\
            <excluded-event-records>{excluded}</excluded-event-records><state>active</state>\
            </receiver></receivers></subscription>"
        )
    }

    fn expired(&self, now: i64) -> bool {
        self.stop.as_ref().is_some_and(|stop| stop.timestamp <= now)
    }

    fn observe(&mut self, selection: String, operation: Option<&str>) {
        if let Some(previous) = &self.observed {
            let changes = filter::diff(previous, &selection);
            if !changes.is_empty() {
                // Keep successive edits during dampening, including a change
                // followed by a revert to the last published value.
                self.pending.extend(changes);
                if let Some(op) = operation {
                    self.operation = op.to_owned();
                }
            }
        }
        self.observed = Some(selection);
    }

    fn setup(&mut self, initial: bool, now: i64) {
        self.next_update = match &self.trigger {
            Trigger::Stream => None,
            Trigger::Periodic { period, anchor } => {
                self.pending.clear();
                self.operation.clear();
                let interval = i64::from(*period) * CENTISECOND_MS;
                let first = anchor.as_ref().map(|t| t.timestamp);
                Some(match first {
                    Some(start) if start > now => start,
                    Some(start) => start + ((now - start) / interval + 1) * interval,
                    None if initial => now,
                    None => now + interval,
                })
            }
            Trigger::OnChange { sync, .. } => (initial && *sync).then_some(now),
        };
    }

    fn due(&self, now: i64) -> bool {
        if self.next_update.is_some_and(|t| t <= now) {
            return true;
        }
        match self.trigger {
            Trigger::OnChange { dampening, .. } if !self.pending.is_empty() => self
                .last_update
                .is_none_or(|last| now >= last + i64::from(dampening) * CENTISECOND_MS),
            _ => false,
        }
    }

    fn push(&mut self, selection: String, now: i64, revision: u64, quiet: bool) -> String {
        let id = self.id;
        let (event, body) = if let Some(next) = self.next_update {
            self.next_update = match self.trigger {
                Trigger::Periodic { period, .. } => {
                    let interval = i64::from(period) * CENTISECOND_MS;
                    Some(next + ((now - next).max(0) / interval + 1) * interval)
                }
                _ => {
                    self.patch = 0;
                    None
                }
            };
            self.observed = Some(selection.clone());
            (
                "yang-push-update",
                format!(
                    r#"<push-update xmlns="{PUSH}"><id>{id}</id><datastore-contents>{selection}</datastore-contents></push-update>"#
                ),
            )
        } else {
            self.observe(selection, None);
            let operation = if self.operation.is_empty() {
                "datastore changed".into()
            } else {
                escape(&self.operation)
            };
            let patch = self.patch;
            self.patch = self.patch.wrapping_add(1);
            let edits = filter::edits(&self.pending);
            (
                "yang-push-change-update",
                format!(
                    r#"<push-change-update xmlns="{PUSH}"><id>{id}</id><datastore-changes><yang-patch><patch-id>{patch}</patch-id><comment>{operation}</comment>{edits}</yang-patch></datastore-changes></push-change-update>"#
                ),
            )
        };
        self.pending.clear();
        self.operation.clear();
        self.sent += 1;
        self.last_update = Some(now);
        log(
            quiet,
            event,
            json!({"sessionId":self.sid.to_string(),"subscriptionId":id.to_string(),"revision":revision}),
        );
        envelope(&body)
    }
}

#[derive(Default)]
pub(super) struct Subscriptions {
    pub(super) username: String,
    pub(super) quiet: bool,
    next_id: u32,
    legacy: BTreeMap<u32, Legacy>,
    dynamic: BTreeMap<u32, Dynamic>,
    outgoing: Vec<(u32, String)>,
}

impl Subscriptions {
    pub(super) fn status(&self, sid: u32) -> Value {
        let legacy = self.legacy.get(&sid);
        let dynamic: Vec<_> = self
            .dynamic
            .values()
            .filter(|s| s.sid == sid)
            .map(Dynamic::status)
            .collect();
        json!({"subscribed":legacy.is_some() || !dynamic.is_empty(),
            "subscription":legacy.map(Legacy::status),"dynamicSubscriptions":dynamic})
    }

    pub(super) fn xml(&self) -> String {
        if !datastore::models_available() {
            return String::new();
        }
        let username = if self.username.is_empty() {
            "unknown"
        } else {
            &self.username
        };
        let entries: String = self
            .dynamic
            .values()
            .map(|s| s.state_xml(username))
            .collect();
        format!(
            r#"<streams xmlns="{SN}"><stream><name>NETCONF</name><description>NetNexus mock event stream</description></stream></streams><subscriptions xmlns="{SN}">{entries}</subscriptions>"#
        )
    }

    fn selection(&self, id: u32, store: &Store) -> RpcResult<String> {
        let sub = &self.dynamic[&id];
        let name = sub
            .datastore
            .as_deref()
            .expect("only YANG-Push selects data");
        let xml = if name == "operational" {
            let mut source = store.render("running", true)?;
            source.push_str(&self.xml());
            if sub.filter.as_ref().is_some_and(|f| f.kind == "subtree") {
                source.push_str(&store.discovery());
            }
            source
        } else {
            store.render(name, false)?
        };
        match &sub.filter {
            Some(filter) => filter.apply(&xml),
            None => Ok(xml),
        }
    }

    fn setup(&mut self, id: u32, store: &Store, initial: bool, now: i64) -> RpcResult<()> {
        let sub = self.dynamic.get_mut(&id).unwrap();
        sub.setup(initial, now);
        if matches!(sub.trigger, Trigger::OnChange { .. }) && sub.next_update.is_none() {
            let selection = self.selection(id, store)?;
            self.dynamic.get_mut(&id).unwrap().observe(selection, None);
        }
        Ok(())
    }

    fn end(&mut self, id: u32, reason: &str) {
        if let Some(sub) = self.dynamic.remove(&id) {
            log(
                self.quiet,
                "dynamic-subscription-ended",
                json!({"sessionId":sub.sid.to_string(),
                "subscriptionId":id.to_string(),"reason":reason}),
            );
        }
    }

    fn end_legacy(&mut self, sid: u32, reason: &str) {
        if self.legacy.remove(&sid).is_some() {
            log(
                self.quiet,
                "subscription-ended",
                json!({"sessionId":sid.to_string(),"reason":reason}),
            );
        }
    }

    pub(super) fn disconnect(&mut self, sid: u32) {
        self.end_legacy(sid, "session-close");
        let ids: Vec<_> = self
            .dynamic
            .values()
            .filter(|s| s.sid == sid)
            .map(|s| s.id)
            .collect();
        for id in ids {
            self.end(id, "session-close");
        }
        self.outgoing.retain(|(target, _)| *target != sid);
    }

    pub(super) fn lifecycle(
        &mut self,
        id: &str,
        event: &str,
        reason: &str,
        terminate: bool,
    ) -> RpcResult<bool> {
        let Ok(id) = id.parse::<u32>() else {
            return Ok(false);
        };
        let Some(sub) = self.dynamic.get_mut(&id) else {
            return Ok(false);
        };
        let event = if terminate {
            "subscription-terminated"
        } else {
            event
        };
        let reason = if reason.is_empty() {
            "no-such-subscription"
        } else {
            reason
        };
        let extra = match event {
            "subscription-started" | "subscription-modified" => sub.policy(),
            "subscription-terminated" => parse::termination_reason(reason)?,
            "replay-completed" => String::new(),
            _ => {
                return Err(invalid(format!(
                    "unsupported subscription state event: {event}"
                )))
            }
        };
        let body = format!(r#"<{event} xmlns="{SN}"><id>{id}</id>{extra}</{event}>"#);
        self.outgoing.push((sub.sid, envelope(&body)));
        sub.sent += 1;
        log(
            self.quiet,
            "subscription-state-notification",
            json!({"sessionId":sub.sid.to_string(),
            "subscriptionId":id.to_string(),"notification":event,
            "reason":(event=="subscription-terminated").then_some(reason)}),
        );
        if terminate {
            self.end(id, reason);
        }
        Ok(true)
    }

    pub(super) fn notify(&mut self, msg: &str, store: &Store, changed: bool) {
        let now = Utc::now().timestamp_millis();
        let payload = format!(
            r#"<mock-event xmlns="{MOCK}"><message>{}</message><datastore-revision>{}</datastore-revision></mock-event>"#,
            escape(msg),
            store.revision
        );
        let matches = |filter: &Option<Filter>, sid: u32, id: Option<u32>| {
            let Some(filter) = filter else { return true };
            match filter.apply(&payload) {
                Ok(xml) => !xml.trim().is_empty(),
                Err(error) => {
                    log(
                        self.quiet,
                        "notification-filter-error",
                        json!({"sessionId":sid.to_string(),
                        "subscriptionId":id.map(|id|id.to_string()),"message":error.to_string()}),
                    );
                    false
                }
            }
        };
        for (&sid, sub) in &self.legacy {
            if sub.stop.as_ref().is_none_or(|t| t.timestamp > now)
                && matches(&sub.filter, sid, None)
            {
                self.outgoing.push((sid, envelope(&payload)));
            }
        }
        let mut on_change = Vec::new();
        for sub in self.dynamic.values_mut() {
            if sub.expired(now) {
                continue;
            }
            match sub.trigger {
                Trigger::Stream if matches(&sub.filter, sub.sid, Some(sub.id)) => {
                    sub.sent += 1;
                    self.outgoing.push((sub.sid, envelope(&payload)));
                }
                Trigger::Stream => sub.excluded += 1,
                Trigger::OnChange { .. } if changed => on_change.push(sub.id),
                _ => {}
            }
        }
        for id in on_change {
            match self.selection(id, store) {
                Ok(selection) => self
                    .dynamic
                    .get_mut(&id)
                    .unwrap()
                    .observe(selection, Some(msg)),
                Err(error) => log(
                    self.quiet,
                    "notification-filter-error",
                    json!({"sessionId":self.dynamic[&id].sid.to_string(),
                        "subscriptionId":id.to_string(), "message":error.to_string()}),
                ),
            }
        }
    }

    pub(super) fn tick(&mut self, store: &Store) -> Vec<(u32, String)> {
        let now = Utc::now().timestamp_millis();
        let mut complete = Vec::new();
        let mut ready = 0;
        for (&sid, sub) in &mut self.legacy {
            if sub.stop.as_ref().is_some_and(|t| t.timestamp <= now) {
                complete.push(sid);
            } else if sub.ready_at.is_some_and(|t| t <= now) {
                sub.ready_at = None;
                ready += 1;
            }
        }
        for sid in complete {
            self.outgoing
                .push((sid, envelope("<notificationComplete/>")));
            self.end_legacy(sid, "stop-time");
        }
        let mut expired = Vec::new();
        let mut due = Vec::new();
        for (&id, sub) in &self.dynamic {
            if sub.expired(now) {
                expired.push(id);
            } else if sub.due(now) {
                due.push(id);
            }
        }
        for id in expired {
            self.end(id, "stop-time");
        }
        for _ in 0..ready {
            self.notify("subscription-ready", store, false);
        }
        for id in due {
            match self.selection(id, store) {
                Ok(selection) => {
                    let sub = self.dynamic.get_mut(&id).unwrap();
                    let xml = sub.push(selection, now, store.revision, self.quiet);
                    self.outgoing.push((sub.sid, xml));
                }
                Err(error) => {
                    log(
                        self.quiet,
                        "notification-filter-error",
                        json!({"subscriptionId":id.to_string(),
                        "message":error.to_string()}),
                    );
                    self.end(id, "filter-error");
                }
            }
        }
        std::mem::take(&mut self.outgoing)
    }
}

impl Subscriptions {
    pub(super) fn rpc(&mut self, sid: u32, op: Node<'_, '_>, store: &Store) -> RpcResult<String> {
        parse::namespaces(op)?;
        let now = Utc::now().timestamp_millis();
        let name = op.tag_name().name();
        match name {
            "create-subscription" => return self.create(sid, op, now),
            "establish-subscription" => return self.establish(sid, op, store, now),
            _ => {}
        }
        let id = parse::id(op)?;
        if name == "kill-subscription" {
            if !self.lifecycle(
                &id.to_string(),
                "subscription-terminated",
                "no-such-subscription",
                true,
            )? {
                return Err(
                    invalid(format!("subscription does not exist: {id}")).app_tag(NO_SUBSCRIPTION)
                );
            }
            return Ok(OK.into());
        }
        let owned = self.dynamic.get_mut(&id).filter(|sub| sub.sid == sid);
        if name == "resync-subscription" {
            let sub = owned.ok_or_else(|| {
                invalid("subscription cannot be resynchronized on this NETCONF session")
                    .app_tag("ietf-yang-push:no-such-subscription-resync")
            })?;
            if !matches!(sub.trigger, Trigger::OnChange { .. }) {
                return Err(unsupported(
                    "the existing subscription does not support on-change synchronization",
                )
                .app_tag("ietf-yang-push:on-change-sync-unsupported"));
            }
            sub.next_update = Some(now);
            return Ok(OK.into());
        }
        let sub = owned.ok_or_else(|| {
            invalid(format!(
                "subscription does not exist on this NETCONF session: {id}"
            ))
            .app_tag(NO_SUBSCRIPTION)
        })?;
        if name == "delete-subscription" {
            self.end(id, name);
            return Ok(OK.into());
        }
        let stop = parse::stop(op, now)?;
        let target = parse::target(op, store)?;
        let (filter, trigger) = if let Some(name) = &sub.datastore {
            let target = target.ok_or_else(|| {
                missing("modify-subscription requires its mandatory datastore target")
            })?;
            if parse::stream_filter(op) {
                return Err(invalid(
                    "a datastore subscription cannot use a stream filter",
                ));
            }
            if *name != target {
                return Err(invalid(
                    "a dynamic subscription cannot change its datastore",
                ));
            }
            (
                parse::filter(op, true)?,
                parse::trigger(op, Some(&sub.trigger))?,
            )
        } else {
            if target.is_some() {
                return Err(invalid("a stream subscription cannot become YANG-Push"));
            }
            if parse::datastore_policy(op) {
                return Err(invalid("a stream subscription cannot use YANG-Push policy"));
            }
            if !parse::stream_filter(op) {
                return Err(missing(
                    "modify-subscription requires its mandatory stream target",
                ));
            }
            (parse::filter(op, false)?, Trigger::Stream)
        };
        if let Some(filter) = filter {
            sub.filter = Some(filter);
        }
        sub.trigger = trigger;
        if stop.is_some() {
            sub.stop = stop;
        }
        log(
            self.quiet,
            "dynamic-subscription-modified",
            json!({"sessionId":sid.to_string(),"subscriptionId":id.to_string(),
            "filterType":sub.filter.as_ref().map(|f|f.kind),"trigger":sub.trigger.kind()}),
        );
        self.setup(id, store, false, now)?;
        Ok(OK.into())
    }

    fn create(&mut self, sid: u32, op: Node<'_, '_>, now: i64) -> RpcResult<String> {
        if self.dynamic.values().any(|s| s.sid == sid) {
            return Err(unsupported(CONFLICT).protocol());
        }
        if self.legacy.contains_key(&sid) {
            return Err(RpcError::new(
                "operation-failed",
                "this NETCONF session already has an active RFC 5277 subscription",
            ));
        }
        if count(op, "stream") > 1 {
            return Err(invalid("create-subscription accepts at most one stream"));
        }
        if child(op, "stream").is_some() && text(op, "stream") != "NETCONF" {
            return Err(invalid(
                "the mock supports only the NETCONF notification stream",
            ));
        }
        if count(op, "filter") > 1 {
            return Err(invalid("create-subscription accepts at most one filter"));
        }
        let filter = child(op, "filter")
            .map(|node| Filter::parse(node, false))
            .transpose()?;
        if count(op, "startTime") > 1 || count(op, "stopTime") > 1 {
            return Err(invalid("startTime and stopTime may appear at most once"));
        }
        let start = parse::time(op, "startTime")?;
        let stop = parse::time(op, "stopTime")?;
        if start.as_ref().is_some_and(|time| time.timestamp > now) {
            return Err(invalid("startTime must not be later than the current time"));
        }
        if let Some(stop) = &stop {
            let start = start
                .as_ref()
                .ok_or_else(|| invalid("stopTime requires startTime"))?;
            if stop.timestamp <= start.timestamp {
                return Err(invalid("stopTime must be later than startTime"));
            }
        }
        let sub = Legacy {
            filter,
            start,
            stop,
            ready_at: Some(now + READY_DELAY_MS),
        };
        let mut data = sub.status();
        data["sessionId"] = json!(sid.to_string());
        log(self.quiet, "subscription-created", data);
        self.legacy.insert(sid, sub);
        Ok(OK.into())
    }

    fn establish(
        &mut self,
        sid: u32,
        op: Node<'_, '_>,
        store: &Store,
        now: i64,
    ) -> RpcResult<String> {
        if self.legacy.contains_key(&sid) {
            return Err(unsupported(CONFLICT).protocol());
        }
        parse::qos(op)?;
        let datastore = parse::target(op, store)?;
        let streams = count(op, "stream");
        if streams > 1 || (streams == 1 && datastore.is_some()) {
            return Err(invalid(
                "establish-subscription requires exactly one target",
            ));
        }
        let (stop, filter, trigger) = if datastore.is_some() {
            if parse::stream_filter(op) {
                return Err(invalid(
                    "a datastore subscription cannot use a stream filter",
                ));
            }
            (
                parse::stop(op, now)?,
                parse::filter(op, true)?,
                parse::trigger(op, None)?,
            )
        } else {
            if streams != 1 {
                return Err(missing("event stream subscriptions require stream"));
            }
            if text(op, "stream") != "NETCONF" {
                return Err(invalid("the mock supports only the NETCONF event stream"));
            }
            if parse::datastore_policy(op) {
                return Err(invalid(
                    "an event stream subscription cannot use YANG-Push policy",
                ));
            }
            if child(op, "replay-start-time").is_some() {
                return Err(unsupported("the mock does not retain an event replay log")
                    .app_tag("ietf-subscribed-notifications:replay-unsupported"));
            }
            (
                parse::stop(op, now)?,
                parse::filter(op, false)?,
                Trigger::Stream,
            )
        };
        let id = self.next_id.max(FIRST_DYNAMIC_ID);
        self.next_id = id
            .checked_add(1)
            .ok_or_else(|| RpcError::new("resource-denied", "subscription ID space exhausted"))?;
        let data = json!({"sessionId":sid.to_string(),"subscriptionId":id.to_string(),
            "target":if datastore.is_some() { "datastore" } else { "stream" },
            "stream":datastore.is_none().then_some("NETCONF"),"datastore":datastore,"trigger":trigger.kind()});
        self.dynamic.insert(
            id,
            Dynamic {
                sid,
                id,
                datastore,
                trigger,
                filter,
                stop,
                sent: 0,
                excluded: 0,
                next_update: None,
                last_update: None,
                observed: None,
                pending: Vec::new(),
                operation: String::new(),
                patch: 0,
            },
        );
        if let Err(error) = self.setup(id, store, true, now) {
            self.dynamic.remove(&id);
            return Err(error);
        }
        log(self.quiet, "dynamic-subscription-created", data);
        Ok(format!(r#"<id xmlns="{SN}">{id}</id>"#))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use roxmltree::Document;

    fn rpc(subs: &mut Subscriptions, store: &Store, owner: u32, xml: &str) -> RpcResult<String> {
        let doc = Document::parse(xml).unwrap();
        subs.rpc(owner, doc.root_element(), store)
    }

    #[test]
    fn legacy_stop_completes_once_and_does_not_block_future_subscriptions() {
        let store = Store::default();
        let mut subs = Subscriptions::default();
        let xml = format!(
            r#"<create-subscription xmlns="{NOTIFICATION}"><startTime>2020-01-01T00:00:00Z</startTime><stopTime>2020-01-01T00:00:01Z</stopTime></create-subscription>"#
        );
        rpc(&mut subs, &store, 7, &xml).unwrap();
        let stream = format!(
            r#"<establish-subscription xmlns="{SN}"><stream>NETCONF</stream></establish-subscription>"#
        );
        assert_eq!(
            rpc(&mut subs, &store, 7, &stream).unwrap_err().tag,
            "operation-not-supported"
        );
        let notifications = subs.tick(&store);
        assert_eq!(notifications.len(), 1);
        assert!(notifications[0].1.contains("<notificationComplete/>"));
        rpc(&mut subs, &store, 7, &stream).unwrap();
        assert!(subs.tick(&store).is_empty());
    }

    #[test]
    fn only_kill_may_remove_a_different_sessions_subscription() {
        let store = Store::default();
        let mut subs = Subscriptions::default();
        let stream = format!(
            r#"<establish-subscription xmlns="{SN}"><stream>NETCONF</stream></establish-subscription>"#
        );
        rpc(&mut subs, &store, 2, &stream).unwrap();
        let op = |name: &str| {
            format!(
                r#"<{name}-subscription xmlns="{SN}"><id>{FIRST_DYNAMIC_ID}</id></{name}-subscription>"#
            )
        };
        assert_eq!(
            rpc(&mut subs, &store, 3, &op("delete"))
                .unwrap_err()
                .app_tag,
            NO_SUBSCRIPTION
        );
        rpc(&mut subs, &store, 3, &op("kill")).unwrap();
        let notifications = subs.tick(&store);
        assert_eq!(notifications.len(), 1);
        assert_eq!(notifications[0].0, 2);
        assert!(notifications[0].1.contains("<subscription-terminated"));
        assert!(subs.dynamic.is_empty());
    }

    #[test]
    fn dampening_preserves_transient_changes_and_resync_resets_the_patch_id() {
        let mut store = Store::default();
        let mut subs = Subscriptions::default();
        let start = format!(
            r#"<establish-subscription xmlns="{SN}" xmlns:yp="{PUSH}" xmlns:ds="{DATASTORES}"><yp:datastore>ds:running</yp:datastore><yp:on-change><yp:dampening-period>6000</yp:dampening-period></yp:on-change></establish-subscription>"#
        );
        rpc(&mut subs, &store, 1, &start).unwrap();
        assert!(subs.tick(&store)[0].1.contains("<push-update"));
        for value in ["transient", "netnexus-mock"] {
            let edit = format!(
                r#"<edit-config><target><running/></target><config><system xmlns="{MOCK}"><hostname>{value}</hostname></system></config></edit-config>"#
            );
            let doc = Document::parse(&edit).unwrap();
            store.rpc(2, doc.root_element(), "").unwrap();
            subs.notify("edit-config running", &store, true);
        }
        assert!(subs.tick(&store).is_empty());
        let modify = format!(
            r#"<modify-subscription xmlns="{SN}" xmlns:yp="{PUSH}" xmlns:ds="{DATASTORES}"><id>{FIRST_DYNAMIC_ID}</id><yp:datastore>ds:running</yp:datastore><yp:on-change/></modify-subscription>"#
        );
        rpc(&mut subs, &store, 1, &modify).unwrap();
        let patch = subs.tick(&store);
        assert!(patch[0].1.contains("<patch-id>0</patch-id>"));
        assert!(patch[0].1.contains("transient"));
        assert!(patch[0].1.contains("netnexus-mock"));
        let sync = format!(
            r#"<resync-subscription xmlns="{PUSH}"><id>{FIRST_DYNAMIC_ID}</id></resync-subscription>"#
        );
        rpc(&mut subs, &store, 1, &sync).unwrap();
        assert!(subs.tick(&store)[0].1.contains("<push-update"));
        assert_eq!(subs.dynamic[&FIRST_DYNAMIC_ID].patch, 0);
        subs.disconnect(1);
        assert!(subs.dynamic.is_empty());
    }
}
