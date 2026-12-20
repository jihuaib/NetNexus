//! Track device-assigned subscription IDs separately from stable local IDs.
//! All lifecycle mutations occur under the SSH generation's state lock.
mod build;
mod policy;
use super::*;
pub(super) use build::build;
use policy::leaf;

const MAX_SUBSCRIPTIONS: usize = 256;
const MAX_SUBSCRIPTION_BYTES: usize = 16 * 1024 * 1024;
const MAX_NOTIFICATION_XML: usize = 2 * 1024 * 1024;
const MAX_REQUEST_PREVIEW: usize = 256 * 1024;

pub(super) fn live(v: &Value) -> bool {
    matches!(string(v, "state"), "ACTIVE" | "SUSPENDED")
}
fn legacy(v: &Value) -> bool {
    v["subscriptionType"] == "rfc5277"
}

fn check_owner(previous: Option<&Value>) -> Result<()> {
    if previous.is_some_and(|s| live(s) && !legacy(s)) {
        return Ok(());
    }
    let unknown = previous.is_some_and(|s| s["state"] == "UNKNOWN");
    Err(failure(
        if unknown {
            "NETCONF_SUBSCRIPTION_STATE_UNKNOWN"
        } else {
            "NETCONF_SUBSCRIPTION_NOT_TRACKED"
        },
        if unknown {
            "订阅状态未知，请重新建立订阅"
        } else {
            "当前 Session 未跟踪此订阅"
        },
        json!({"subscription":previous}),
    ))
}

pub(super) fn classify(
    state: &State,
    node: Node<'_, '_>,
) -> Result<(String, Option<String>, Value)> {
    let op = node.tag_name().name();
    let ns = node.tag_name().namespace();
    let mut owner = None;
    let mut params = json!({});
    match (ns, op) {
        (Some(NOTIFICATION), "create-subscription") => {
            if state.info["supportsNotification"] != true {
                return Err(failure(
                    "NETCONF_NOTIFICATION_NOT_SUPPORTED",
                    "设备未声明 NETCONF :notification 能力",
                    Value::Null,
                ));
            }
            if state
                .subscriptions
                .iter()
                .any(|s| state.current(s) && s["state"] != "TERMINATED")
                || state.pending.values().any(|p| p.request.establishing())
            {
                return Err(failure(
                    "NETCONF_SUBSCRIPTION_ALREADY_ACTIVE",
                    "当前会话已有活动或未确认的订阅",
                    Value::Null,
                ));
            }
            params = policy::legacy(node);
        }
        (Some(SN), "establish-subscription") => {
            if state.info["supportsSubscribedNotifications"] != true {
                return Err(failure(
                    "NETCONF_MODERN_SUBSCRIPTION_NOT_SUPPORTED",
                    "设备未声明 RFC 8640 能力或 encode-xml",
                    Value::Null,
                ));
            }
            if state
                .subscriptions
                .iter()
                .any(|s| state.current(s) && legacy(s) && live(s))
                || state
                    .pending
                    .values()
                    .any(|p| p.request.operation == "create-subscription")
            {
                return Err(failure(
                    "NETCONF_SUBSCRIPTION_PROTOCOL_CONFLICT",
                    "同一 Session 不能同时建立 RFC 5277 和 RFC 8639 订阅",
                    Value::Null,
                ));
            }
            params = policy::modern(node, true)?;
            policy::verify(state, op, &params, None)?;
        }
        (Some(SN), "modify-subscription" | "delete-subscription" | "kill-subscription")
        | (Some(PUSH), "resync-subscription") => {
            let publisher = leaf(node, ns.unwrap(), "id")
                .and_then(|s| s.parse::<u32>().ok())
                .context("缺少有效的订阅 ID")?
                .to_string();
            let previous = state.by_publisher(&publisher);
            let current = previous.filter(|s| live(s));
            if op != "kill-subscription" {
                check_owner(previous)?;
            }
            if op == "modify-subscription" {
                params = policy::modern(node, false)?;
            }
            policy::verify(state, op, &params, current)?;
            owner = current.map(|s| string(s, "id").to_owned());
        }
        _ => return Ok((String::new(), None, params)),
    }
    Ok((op.to_owned(), owner, params))
}

fn set_state(s: &mut Value, status: &str) {
    s["state"] = json!(status);
    s["updatedAt"] = json!(now());
    s["error"] = Value::Null;
    s["desynchronized"] = json!(false);
    s["desynchronizedAt"] = Value::Null;
    s["desynchronizationReason"] = Value::Null;
}
fn terminate(s: &mut Value, reason: &str) {
    set_state(s, "TERMINATED");
    s["terminatedAt"] = json!(now());
    s["terminationReason"] = json!(reason);
}
fn unknown(s: &mut Value, reason: &str, code: &str, message: &str) {
    set_state(s, "UNKNOWN");
    s["desynchronized"] = json!(true);
    s["desynchronizedAt"] = json!(now());
    s["desynchronizationReason"] = json!(reason);
    s["error"] = json!({"code":code,"message":message});
}
fn copy_fields(s: &mut Value, from: &Value, keys: &[&str]) {
    for key in keys {
        s[*key] = from[*key].clone();
    }
}
fn apply_policy(s: &mut Value, params: &Value) {
    if let Some(map) = params.as_object() {
        for (k, v) in map {
            // These leaves are immutable after establishment. Changing to a
            // periodic policy must not erase them for a later on-change policy.
            if matches!(k.as_str(), "syncOnStart" | "excludedChanges")
                && params["updateTrigger"] != "on-change"
                && s.get(k).is_some()
            {
                continue;
            }
            s[k] = v.clone();
        }
    }
    if s["dscp"].is_null()
        && s["capabilitySupport"]["subscribedNotificationFeatures"]
            .as_array()
            .is_some_and(|features| features.iter().any(|f| f == "dscp"))
    {
        s["dscp"] = json!(0);
    }
    if s["targetType"] == "datastore" {
        s["type"] = json!("rfc8641");
        s["subscriptionType"] = json!("yang-push");
        if s["updateTrigger"] == "on-change" {
            s["period"] = Value::Null;
            s["anchorTime"] = Value::Null;
            if s["syncOnStart"].is_null() {
                s["syncOnStart"] = json!(true);
            }
            if s["dampeningPeriod"].is_null() {
                s["dampeningPeriod"] = json!(0);
            }
        } else if s["updateTrigger"] == "periodic" {
            s["dampeningPeriod"] = Value::Null;
        }
    } else if s["targetType"] == "stream" {
        s["type"] = json!("rfc8639");
        s["subscriptionType"] = json!("rfc8639");
    }
}

fn preview(value: &str, limit: usize) -> &str {
    &value[..value.floor_char_boundary(value.len().min(limit))]
}

impl State {
    fn current(&self, s: &Value) -> bool {
        s["profileId"] == self.info["profileId"] && s["sessionId"] == self.info["sessionId"]
    }
    fn by_publisher(&self, id: &str) -> Option<&Value> {
        self.subscriptions
            .iter()
            .rev()
            .find(|s| self.current(s) && s["publisherSubscriptionId"] == id)
    }
    pub(super) fn subscriptions(&self, id: &str) -> Value {
        let list: Vec<_> = self
            .subscriptions
            .iter()
            .filter(|s| id.is_empty() || s["profileId"] == id)
            .collect();
        let count = |name: &str| list.iter().filter(|s| s["state"] == name).count();
        json!({"profileId":id,"subscriptions":list,"total":list.len(),"activeCount":count("ACTIVE"),
            "suspendedCount":count("SUSPENDED"),"unknownCount":count("UNKNOWN"),
            "liveCount":count("ACTIVE")+count("SUSPENDED"),"queriedAt":now()})
    }

    fn changed(&self, s: &Value) {
        self.emit("netconf:subscriptionEvent", s.clone());
        let mut snapshot = self.snapshot();
        snapshot["subscriptionChanged"] = json!(true);
        self.emit("netconf:sessionEvent", snapshot);
    }

    fn prune(&mut self) {
        let mut bytes: usize = self
            .subscriptions
            .iter()
            .filter_map(|s| serde_json::to_vec(s).ok())
            .map(|v| v.len())
            .sum();
        while self.subscriptions.len() > MAX_SUBSCRIPTIONS || bytes > MAX_SUBSCRIPTION_BYTES {
            let Some(index) = self
                .subscriptions
                .iter()
                .position(|s| s["state"] == "TERMINATED")
            else {
                break;
            };
            if let Some(s) = self.subscriptions.remove(index) {
                bytes = bytes.saturating_sub(serde_json::to_vec(&s).map_or(0, |v| v.len()));
            }
        }
    }

    pub(super) fn apply_subscription(
        &mut self,
        req: &rpc::Request,
        root: Node<'_, '_>,
    ) -> Result<Option<Value>> {
        if req.operation.is_empty() {
            return Ok(None);
        }
        let result = if req.establishing() {
            let modern = req.operation == "establish-subscription";
            let kind = if modern { "rfc8639" } else { "rfc5277" };
            let id = format!("{}-{}", kind, Uuid::new_v4());
            let mut s = json!({"id":id,"subscriptionId":id,"type":kind,"subscriptionType":kind,"state":"ACTIVE",
                "createdAt":now(),"terminatedAt":null,"terminationReason":null,"error":null,"desynchronized":false});
            copy_fields(
                &mut s,
                &self.info,
                &[
                    "profileId",
                    "profileName",
                    "host",
                    "port",
                    "sessionId",
                    "baseVersion",
                    "capabilitySupport",
                ],
            );
            if modern {
                let publisher = leaf(root, SN, "id")
                    .and_then(|v| v.parse::<u32>().ok())
                    .ok_or_else(|| {
                        failure(
                            "NETCONF_SUBSCRIPTION_ID_MISSING",
                            "设备未返回有效的订阅 ID",
                            json!({"requestXml":req.xml,"messageId":req.id}),
                        )
                    })?
                    .to_string();
                if self.by_publisher(&publisher).is_some_and(live) {
                    return Err(failure(
                        "NETCONF_DUPLICATE_SUBSCRIPTION_ID",
                        "设备返回重复的订阅 ID",
                        Value::Null,
                    ));
                }
                s["publisherSubscriptionId"] = json!(publisher);
                s["deviceSubscriptionId"] = json!(publisher);
                s["transportBinding"] = json!("rfc8640");
                s["replayStartTimeRevision"] = json!(leaf(root, SN, "replay-start-time-revision"));
            }
            apply_policy(&mut s, &req.parameters);
            self.subscriptions.push_back(s);
            self.subscriptions.back_mut().unwrap()
        } else {
            let Some(id) = req.subscription.as_ref() else {
                return Ok(None);
            };
            let Some(s) = self.subscriptions.iter_mut().find(|s| s["id"] == *id) else {
                return Ok(None);
            };
            if !live(s) {
                return Ok(Some(s.clone()));
            }
            match req.operation.as_str() {
                "modify-subscription" => {
                    if req.raw && s["targetType"] != req.parameters["targetType"] {
                        unknown(
                            s,
                            "raw-target-change-awaiting-subscription-modified",
                            "NETCONF_SUBSCRIPTION_POLICY_SNAPSHOT_PENDING",
                            "订阅目标已切换，等待设备 subscription-modified 快照",
                        );
                    } else {
                        apply_policy(s, &req.parameters);
                        set_state(s, "ACTIVE");
                        s["suspensionReason"] = Value::Null;
                    }
                }
                "resync-subscription" => s["lastResyncAt"] = json!(now()),
                "delete-subscription" | "kill-subscription" => terminate(s, &req.operation),
                _ => return Ok(None),
            }
            s
        };
        result["messageId"] = json!(req.id);
        result["updatedAt"] = json!(now());
        result["requestXml"] = json!(preview(&req.xml, MAX_REQUEST_PREVIEW));
        let snapshot = result.clone();
        self.prune();
        self.changed(&snapshot);
        Ok(Some(snapshot))
    }

    pub(super) fn uncertain(&mut self, id: &str, operation: &str, code: &str, message: &str) {
        if let Some(s) = self
            .subscriptions
            .iter_mut()
            .find(|s| s["id"] == id && live(s))
        {
            unknown(s, &format!("rpc-timeout:{operation}"), code, message);
            let snapshot = s.clone();
            self.changed(&snapshot);
        }
    }
    pub(super) fn terminate_all(&mut self, reason: &str) {
        for s in self
            .subscriptions
            .iter_mut()
            .filter(|s| s["state"] != "TERMINATED")
        {
            terminate(s, reason);
            let _ = self
                .events
                .send(json!({"type":"netconf:subscriptionEvent","data":s}));
        }
    }
    pub(super) fn expire_subscriptions(&mut self) -> Option<Duration> {
        let now = Utc::now();
        let mut changed = false;
        let mut next = None;
        for s in self.subscriptions.iter_mut().filter(|s| live(s)) {
            let Ok(stop) = chrono::DateTime::parse_from_rfc3339(string(s, "stopTime")) else {
                continue;
            };
            if stop <= now {
                terminate(s, "stop-time");
                changed = true;
                let _ = self
                    .events
                    .send(json!({"type":"netconf:subscriptionEvent","data":s}));
            } else if let Ok(wait) = stop.signed_duration_since(now).to_std() {
                next = Some(wait.min(next.unwrap_or(wait)));
            }
        }
        if changed {
            self.emit_state();
        }
        next
    }

    pub(super) fn notification(&mut self, root: Node<'_, '_>) {
        let Some(event) = root
            .children()
            .find(|n| n.is_element() && !n.has_tag_name("eventTime"))
        else {
            return;
        };
        let key = event.tag_name().name();
        let ns = event.tag_name().namespace().unwrap_or_default();
        let lifecycle = ns == SN
            && matches!(
                key,
                "replay-completed"
                    | "subscription-completed"
                    | "subscription-started"
                    | "subscription-suspended"
                    | "subscription-resumed"
                    | "subscription-modified"
                    | "subscription-terminated"
            );
        let modern = lifecycle || ns == PUSH && matches!(key, "push-update" | "push-change-update");
        let publisher = if modern {
            leaf(event, ns, "id")
                .and_then(|id| id.parse::<u32>().ok())
                .map(|v| v.to_string())
        } else {
            None
        };
        let candidates: Vec<_> = self
            .subscriptions
            .iter()
            .filter(|s| !modern && self.current(s) && live(s) && s["targetType"] != "datastore")
            .collect();
        let s = publisher
            .as_deref()
            .and_then(|id| self.by_publisher(id))
            .or_else(|| {
                if candidates.len() == 1 {
                    Some(candidates[0])
                } else {
                    None
                }
            })
            .unwrap_or(&Value::Null);
        let xml = root.document().input_text();
        let name = string(s, "id").to_owned();
        let snapshot = if modern && publisher.is_none() {
            Some(Err(failure(
                "NETCONF_INVALID_SUBSCRIPTION_RPC",
                "缺少有效的订阅 ID",
                Value::Null,
            )))
        } else if lifecycle && matches!(key, "subscription-modified" | "subscription-started") {
            Some(policy::modern(event, true))
        } else {
            None
        };
        let mut record = json!({
            "state":s["state"].as_str().unwrap_or("UNSUBSCRIBED"),"eventName":key,
            "eventTime":text(root,"eventTime"),"namespace":ns,"receivedAt":now(),
            "publisherSubscriptionId":publisher.as_deref().or_else(||s["publisherSubscriptionId"].as_str()),
            "candidateSubscriptionIds":if candidates.len()>1{candidates.iter().map(|v|&v["id"]).collect::<Vec<_>>()}else{vec![]},
            "xml":preview(xml,MAX_NOTIFICATION_XML),"xmlTruncated":xml.len()>MAX_NOTIFICATION_XML,
            "subscriptionParameters":snapshot.as_ref().and_then(|v|v.as_ref().ok()),
            "subscriptionParameterError":snapshot.as_ref().and_then(|v|v.as_ref().err()).map(error_data)
        });
        copy_fields(
            &mut record,
            &self.info,
            &[
                "profileId",
                "profileName",
                "host",
                "port",
                "sessionId",
                "baseVersion",
                "capabilitySupport",
            ],
        );
        copy_fields(
            &mut record,
            s,
            &[
                "subscriptionId",
                "subscriptionType",
                "targetType",
                "stream",
                "datastore",
            ],
        );
        self.emit("netconf:notification", record);
        let Some(s) = self
            .subscriptions
            .iter_mut()
            .find(|s| s["id"] == name && s["state"] != "TERMINATED")
        else {
            return;
        };
        if key == "notificationComplete" && ns == NOTIFICATION && legacy(s) {
            terminate(s, "notification-complete");
        } else if lifecycle && !legacy(s) {
            let reason = leaf(event, SN, "reason");
            match key {
                "subscription-suspended" => {
                    set_state(s, "SUSPENDED");
                    s["suspendedAt"] = json!(now());
                    s["suspensionReason"] = json!(reason);
                }
                "subscription-resumed" => {
                    set_state(s, "ACTIVE");
                    s["resumedAt"] = json!(now());
                    s["suspensionReason"] = Value::Null;
                }
                "subscription-modified" => {
                    if let Some(Ok(params)) = snapshot {
                        set_state(s, "ACTIVE");
                        apply_policy(s, &params);
                        s["suspensionReason"] = Value::Null;
                        s["modifiedNotificationAt"] = json!(now());
                        s["modifiedNotificationXml"] = json!(preview(xml, MAX_REQUEST_PREVIEW));
                    } else {
                        unknown(
                            s,
                            "invalid-subscription-modified-notification",
                            "NETCONF_INVALID_SUBSCRIPTION_NOTIFICATION",
                            "设备返回的订阅快照无效",
                        );
                    }
                }
                "replay-completed" => s["replayCompletedAt"] = json!(now()),
                "subscription-completed" => terminate(s, key),
                "subscription-terminated" => terminate(
                    s,
                    &reason.map_or_else(|| key.to_owned(), |r| format!("{key}:{r}")),
                ),
                _ => return,
            }
        } else {
            return;
        }
        let snapshot = s.clone();
        self.changed(&snapshot);
    }
}
