//! Bounded Trap history. Store only the decoded, redacted payload, not the
//! wire packet or a copy of MIB descriptions for every notification.
use crate::{
    config::{number, MAX_HISTORY},
    enrich::{self, MAX_RESULT_BYTES},
    mib::Mib,
    trap_event, AGENT_CONNECTION, HISTORY_CLEARED, TRAP_BATCH_RECEIVED,
};
use chrono::{DateTime, Local, SecondsFormat, SubsecRound, Utc};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::{IpAddr, SocketAddr},
    sync::Arc,
};
use subtle::ConstantTimeEq;
use tokio::sync::broadcast;

const MASKED_COMMUNITY: &str = "••••••••";
const MAX_HISTORY_BYTES: usize = 128 * 1024 * 1024;
const DEFAULT_PAGE_SIZE: usize = 20;
const MAX_PAGE_SIZE: usize = 1000;
const RECENT_WINDOW: chrono::Duration = chrono::Duration::hours(1);
const TIMESTAMP_MILLISECOND_DIGITS: u16 = 3;

pub(super) struct Entry {
    id: String,
    time: DateTime<Utc>,
    source: IpAddr,
    version: String,
    data: Box<[u8]>,
}

impl Entry {
    fn read(&self, mib: &Mib, remaining: &mut usize, summary_only: bool) -> Result<Value, String> {
        let mut data = serde_json::from_slice(&self.data).map_err(|_| "读取 Trap 数据失败")?;
        enrich::trap(mib, &mut data, remaining, summary_only)?;
        Ok(data)
    }
}

struct Filter<'a> {
    version: &'a str,
    source: &'a str,
    match_community: Option<bool>,
    range: Option<(DateTime<Utc>, DateTime<Utc>)>,
}

impl<'a> Filter<'a> {
    fn new(filters: &'a Value, community: &str) -> Self {
        let parse = |key: &str| {
            filters["timeRange"][key]
                .as_str()?
                .parse::<DateTime<Utc>>()
                .ok()
        };
        let match_community = filters["community"]
            .as_str()
            .filter(|c| !c.is_empty())
            .map(|candidate| bool::from(community.as_bytes().ct_eq(candidate.as_bytes())));
        Self {
            version: filters["version"].as_str().unwrap_or_default(),
            source: filters["sourceIp"].as_str().unwrap_or_default(),
            match_community,
            range: parse("start").zip(parse("end")),
        }
    }

    fn matches(&self, entry: &Entry) -> bool {
        (self.version.is_empty() || entry.version == self.version)
            && (self.source.is_empty() || entry.source.to_string().contains(self.source))
            && self
                .match_community
                .is_none_or(|matches| matches && entry.version != "v3")
            && self
                .range
                .is_none_or(|(start, end)| (start..=end).contains(&entry.time))
    }
}

#[derive(Default)]
struct Batch {
    count: u64,
    sources: HashSet<IpAddr>,
}

pub struct History {
    events: broadcast::Sender<Value>,
    entries: VecDeque<Arc<Entry>>,
    sources: HashMap<IpAddr, usize>,
    limit: usize,
    bytes: usize,
    pub total: u64,
    batch: Batch,
}

impl History {
    pub fn new(events: broadcast::Sender<Value>, limit: usize) -> Self {
        Self {
            events,
            entries: VecDeque::new(),
            sources: HashMap::new(),
            limit,
            bytes: 0,
            total: 0,
            batch: Batch::default(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn clear(&mut self) {
        *self = Self::new(self.events.clone(), self.limit);
        trap_event(
            &self.events,
            HISTORY_CLEARED,
            json!({"totalTraps":0,"historyCount":0}),
        );
    }

    /// Returns true when a new aggregation window needs to be scheduled.
    pub fn record(&mut self, mut data: Value, peer: SocketAddr) -> bool {
        self.total += 1;
        // Inclusive filters must match the exact timestamp shown in the UI.
        let time = Utc::now().trunc_subsecs(TIMESTAMP_MILLISECOND_DIGITS);
        let timestamp = time.to_rfc3339_opts(SecondsFormat::Millis, true);
        let id = format!("trap_{}_{}", time.timestamp_millis(), self.total);
        let source = peer.ip();
        let version = data["version"].as_str().unwrap_or_default().to_owned();
        data["id"] = json!(id);
        data["timestamp"] = json!(timestamp);
        data["sourceIp"] = json!(source);
        data["sourcePort"] = json!(peer.port());
        if version != "v3" {
            data["community"] = json!(MASKED_COMMUNITY);
        }
        let data = serde_json::to_vec(&data)
            .expect("JSON Trap value")
            .into_boxed_slice();
        self.bytes += data.len();
        self.entries.push_front(Arc::new(Entry {
            id,
            time,
            source,
            version,
            data,
        }));
        let count = self.sources.entry(source).or_default();
        if *count == 0 {
            trap_event(
                &self.events,
                AGENT_CONNECTION,
                json!({
                    "ip":source,"firstSeen":timestamp,"trapCount":0,"lastTrapTime":null,"status":"online"
                }),
            );
        }
        *count += 1;
        while self.entries.len() > self.limit || self.bytes > MAX_HISTORY_BYTES {
            let Some(old) = self.entries.pop_back() else {
                break;
            };
            self.bytes -= old.data.len();
            if let Some(count) = self.sources.get_mut(&old.source) {
                *count -= 1;
                if *count == 0 {
                    self.sources.remove(&old.source);
                }
            }
        }
        self.batch.count += 1;
        if self.batch.sources.len() < MAX_HISTORY {
            self.batch.sources.insert(source);
        }
        self.batch.count == 1
    }

    pub fn flush(&mut self) {
        if self.batch.count == 0 {
            return;
        }
        let batch = std::mem::take(&mut self.batch);
        let latest = self.entries.front();
        trap_event(
            &self.events,
            TRAP_BATCH_RECEIVED,
            json!({
                "changedCount":batch.count,
                "totalTraps":self.total,
                "historyCount":self.entries.len(),
                "sourceIpCount":batch.sources.len(),
                "latestTrapAt":latest.map(|e|e.time.to_rfc3339_opts(SecondsFormat::Millis,true)),
                "latestSourceIp":latest.map(|e|e.source),
            }),
        );
    }

    // Snapshot just the requested page while holding the history lock. JSON
    // decoding and MIB enrichment happen after the receiver can write again.
    pub fn page(&self, query: &Value, community: &str) -> Result<Page, String> {
        let filter = Filter::new(&query["filters"], community);
        let size = number(&query["pageSize"], DEFAULT_PAGE_SIZE, "分页大小")?;
        let size = if size == 0 {
            DEFAULT_PAGE_SIZE
        } else {
            size.min(MAX_PAGE_SIZE)
        };
        let now = Local::now();
        let today = now
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .and_then(|t| t.and_local_timezone(Local).earliest())
            .unwrap_or(now)
            .to_utc();
        let recent = now.to_utc() - RECENT_WINDOW;
        let mut today_count = 0usize;
        let mut recent_count = 0usize;
        let mut matches = Vec::new();
        for entry in &self.entries {
            today_count += usize::from(entry.time >= today);
            recent_count += usize::from(entry.time >= recent);
            if filter.matches(entry) {
                matches.push(entry);
            }
        }
        let total = matches.len();
        let page = number(&query["page"], 1usize, "页码")?.clamp(1, total.div_ceil(size).max(1));
        let entries = matches
            .into_iter()
            .skip((page - 1) * size)
            .take(size)
            .cloned()
            .collect();
        let summary = json!({
            "page":page,"pageSize":size,"total":total,
            "totalTraps":self.total,"historyCount":self.entries.len(),
            "todayTraps":today_count,"recentTraps":recent_count,
            "onlineAgents":self.sources.len(),"maxTrapHistory":self.limit,
        });
        Ok(Page::List {
            entries,
            summary,
            include_mib: query["includeMib"].as_bool().unwrap_or(true),
            summary_only: query["summaryOnly"] == true,
        })
    }

    pub fn detail(&self, id: &str) -> Result<Page, String> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.id == id)
            .ok_or("未找到对应的 Trap 记录")?;
        Ok(Page::Detail(entry.clone()))
    }
}

pub(super) enum Page {
    Detail(Arc<Entry>),
    List {
        entries: Vec<Arc<Entry>>,
        summary: Value,
        include_mib: bool,
        summary_only: bool,
    },
}

impl Page {
    pub fn read(self, mib: &Mib) -> Result<Value, String> {
        let mut remaining = MAX_RESULT_BYTES;
        let (entries, mut summary, include_mib, summary_only) = match self {
            Self::Detail(entry) => return entry.read(mib, &mut remaining, false),
            Self::List {
                entries,
                summary,
                include_mib,
                summary_only,
            } => (entries, summary, include_mib, summary_only),
        };
        let list = entries
            .iter()
            .map(|entry| entry.read(mib, &mut remaining, summary_only))
            .collect::<Result<Vec<_>, _>>()?;
        summary["list"] = Value::Array(list);
        // Keep OID translations on each row, even when callers opt out of
        // copying the full workspace report on every refresh.
        if include_mib {
            summary["mib"] = mib.summary();
        }
        Ok(summary)
    }
}
