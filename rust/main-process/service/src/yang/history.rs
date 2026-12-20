use anyhow::{bail, ensure, Result};
use chrono::Utc;
use serde_json::{json, Value};
use std::collections::VecDeque;
use uuid::Uuid;

const HISTORY_RECORDS: usize = 500;
const HISTORY_BYTES: usize = 16 * 1024 * 1024;
const XML_BYTES: usize = 2 * 1024 * 1024;
const PROFILE_SUBSCRIPTIONS: usize = 256;
const MAX_ACTION_BYTES: usize = 128 * 1024;

#[derive(Default)]
pub struct History {
    records: VecDeque<Value>,
    subscriptions: VecDeque<Value>,
    bytes: usize,
    received: u64,
    dropped: u64,
}

fn size(v: &Value) -> usize {
    serde_json::to_vec(v).map_or(0, |v| v.len())
}
fn record_bytes(v: &Value) -> usize {
    v["estimatedBytes"].as_u64().unwrap_or_default() as usize
}
fn select(item: &Value, req: &Value) -> bool {
    if let Some(ids) = req["ids"].as_array() {
        return ids.contains(&item["id"]);
    }
    if req["id"].is_string() {
        return req["id"] == item["id"];
    }
    let scope = req.get("scope").unwrap_or(req);
    let kind = scope["kind"].as_str().unwrap_or_else(|| {
        if scope["subscriptionId"].is_string() {
            "subscription"
        } else if scope["sessionId"].is_string() {
            "session"
        } else if scope["profileId"].is_string() {
            "profile"
        } else {
            "all"
        }
    });
    kind == "all"
        || (item["profileId"] == scope["profileId"]
            && (kind == "profile"
                || (item["sessionId"] == scope["sessionId"]
                    && (kind == "session"
                        || (kind == "subscription"
                            && item["subscriptionId"] == scope["subscriptionId"])))))
}

impl History {
    pub fn summary(&self) -> Value {
        let last = self.records.front().unwrap_or(&Value::Null);
        let mut latest = Value::Null;
        if !last.is_null() {
            for key in [
                "historyId",
                "id",
                "profileId",
                "profileName",
                "host",
                "port",
                "sessionId",
                "subscriptionId",
                "eventName",
                "namespace",
                "receivedAt",
                "eventTime",
            ] {
                latest[key] = last[key].clone();
            }
        }
        json!({"total":self.records.len(),"unread":self.records.iter().filter(|r|r["read"]!=true).count(),
            "received":self.received,"dropped":self.dropped,"totalBytes":self.bytes,"latest":latest,
            "lastReceivedAt":last["receivedAt"].as_str().unwrap_or(""),"lastEventName":last["eventName"].as_str().unwrap_or(""),"updatedAt":Utc::now().to_rfc3339()})
    }

    pub fn push(&mut self, data: &mut Value) {
        let id = format!("netconf-notification-{}", Uuid::new_v4());
        if !data["id"].is_null() {
            data["sourceEventId"] = data["id"].take();
        }
        data["id"] = json!(id);
        data["historyId"] = json!(id);
        data["read"] = json!(false);
        if data["receivedAt"].is_null() {
            data["receivedAt"] = json!(Utc::now().to_rfc3339());
        }
        if let Some(xml) = data["xml"].as_str().filter(|s| s.len() > XML_BYTES) {
            data["xml"] = json!(&xml[..xml.floor_char_boundary(XML_BYTES)]);
            data["xmlTruncated"] = json!(true);
        }
        let bytes = size(data);
        data["estimatedBytes"] = json!(bytes);
        self.records.push_front(data.clone());
        self.bytes += bytes;
        self.received += 1;
        while self.records.len() > HISTORY_RECORDS || self.bytes > HISTORY_BYTES {
            if let Some(old) = self.records.pop_back() {
                self.bytes -= record_bytes(&old);
                self.dropped += 1;
            }
        }
    }

    pub fn subscription(&mut self, data: &Value) {
        let id = data.get("subscriptionId").unwrap_or(&data["id"]);
        if id.is_null() {
            return;
        }
        let profile = &data["profileId"];
        let matching = |s: &Value| s["profileId"] == *profile;
        let mut item = self
            .subscriptions
            .iter()
            .position(|s| matching(s) && s["subscriptionId"] == *id)
            .and_then(|i| self.subscriptions.remove(i))
            .unwrap_or_else(|| json!({}));
        if let Some(fields) = data.as_object() {
            item.as_object_mut().unwrap().extend(fields.clone());
        }
        item["subscriptionId"] = id.clone();
        self.subscriptions.push_back(item);
        let mut count = 0;
        let mut bytes = 0;
        for s in self.subscriptions.iter().filter(|s| matching(s)) {
            count += 1;
            bytes += size(s);
        }
        while count > PROFILE_SUBSCRIPTIONS || bytes > HISTORY_BYTES {
            let Some(i) = self
                .subscriptions
                .iter()
                .position(|s| {
                    matching(s)
                        && !matches!(
                            s["state"].as_str(),
                            Some("ACTIVE" | "SUSPENDED" | "UNKNOWN")
                        )
                })
                .or_else(|| self.subscriptions.iter().position(matching))
            else {
                break;
            };
            bytes -= size(&self.subscriptions.remove(i).unwrap());
            count -= 1;
        }
    }

    pub fn ended(&mut self, id: Option<&str>) {
        for item in self
            .subscriptions
            .iter_mut()
            .filter(|s| id.is_none_or(|id| s["profileId"] == id))
        {
            if matches!(
                item["state"].as_str(),
                Some("ACTIVE" | "SUSPENDED" | "UNKNOWN")
            ) {
                item["state"] = json!("TERMINATED");
                item["status"] = json!("terminated");
                item["terminatedAt"] = json!(Utc::now().to_rfc3339());
            }
        }
    }

    pub fn purge(&mut self, id: &str) {
        self.subscriptions.retain(|s| s["profileId"] != id);
        self.records.retain(|s| s["profileId"] != id);
        self.bytes = self.records.iter().map(record_bytes).sum();
    }

    pub fn query(&mut self, op: &str, req: &Value) -> Result<Value> {
        match op {
            "getNotificationSummary" => Ok(self.summary()),
            "getNotificationHistory" | "getSubscriptions" => {
                let subscriptions: Vec<_> = self
                    .subscriptions
                    .iter()
                    .filter(|s| select(s, req))
                    .collect();
                if op == "getSubscriptions" {
                    let count =
                        |state: &str| subscriptions.iter().filter(|s| s["state"] == state).count();
                    return Ok(
                        json!({"subscriptions":subscriptions,"total":subscriptions.len(),"activeCount":count("ACTIVE"),
                        "suspendedCount":count("SUSPENDED"),"unknownCount":count("UNKNOWN"),"liveCount":count("ACTIVE")+count("SUSPENDED"),
                        "profileId":req["profileId"],"queriedAt":Utc::now().to_rfc3339()}),
                    );
                }
                let records: Vec<_> = self.records.iter().filter(|s| select(s, req)).collect();
                Ok(
                    json!({"notifications":records,"subscriptions":subscriptions,"total":records.len(),"summary":self.summary(),
                    "scope":req["scope"],"limits":{"maxRecords":HISTORY_RECORDS,"maxTotalBytes":HISTORY_BYTES,"maxXmlBytes":XML_BYTES,"maxSubscriptions":PROFILE_SUBSCRIPTIONS}}),
                )
            }
            "markNotificationRead" => {
                let mut updated = 0;
                let read = req["read"].as_bool().unwrap_or(true);
                for s in &mut self.records {
                    if select(s, req) && s["read"] != read {
                        s["read"] = json!(read);
                        updated += 1;
                    }
                }
                Ok(json!({"updated":updated,"summary":self.summary()}))
            }
            "deleteNotificationHistory" | "clearNotificationHistory" => {
                ensure!(
                    op == "clearNotificationHistory"
                        || req["id"].is_string()
                        || req["ids"].is_array()
                        || matches!(
                            req["scope"]["kind"].as_str(),
                            Some("all" | "profile" | "session" | "subscription")
                        )
                        || req["scope"]["profileId"].is_string(),
                    "缺少要删除的通知"
                );
                let before = self.records.len();
                self.records.retain(|s| !select(s, req));
                self.bytes = self.records.iter().map(record_bytes).sum();
                Ok(json!({"removed":before-self.records.len(),"summary":self.summary()}))
            }
            "requestNotificationAction" => {
                ensure!(
                    matches!(
                        req["operation"].as_str(),
                        Some(
                            "disconnect-session"
                                | "modify-subscription"
                                | "delete-subscription"
                                | "resync-subscription"
                        )
                    ),
                    "不支持的通知动作"
                );
                let id = req.get("subscriptionId").unwrap_or(&req["id"]);
                let Some(mut item) = self
                    .subscriptions
                    .iter()
                    .find(|s| {
                        s["profileId"] == req["profileId"]
                            && s["subscriptionId"] == *id
                            && (req["sessionId"].is_null() || req["sessionId"] == s["sessionId"])
                    })
                    .cloned()
                else {
                    bail!("找不到对应的订阅")
                };
                item["operation"] = req["operation"].clone();
                if item["deviceSubscriptionId"].is_null() {
                    item["deviceSubscriptionId"] = item
                        .get("modernSubscriptionId")
                        .unwrap_or(&item["publisherSubscriptionId"])
                        .clone();
                }
                ensure!(
                    size(&item) <= MAX_ACTION_BYTES,
                    "通知动作上下文超过大小限制"
                );
                Ok(item)
            }
            _ => bail!("未知通知操作"),
        }
    }
}
