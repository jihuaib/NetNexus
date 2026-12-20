//! Route Lens and Route Assurance operate on the same committed scopes as the
//! route tables. Missing observations are distinct from reported policy drops.
use crate::{catalog::SourceFile, topology::rib_type};
use crate::{
    number, routes,
    store::{id, now},
};
use anyhow::{ensure, Result};
use ipnet::IpNet;
use netnexus_bgp_codec::safi;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
};

const MIN_EGRESS_PEERS: usize = 2;
const MAX_EVIDENCE_SAMPLES: usize = 25;
const LENS_DEFAULT_RESULTS: u64 = 500;
const LENS_MAX_RESULTS: u64 = 2_000;
const MAX_MATRIX_PAGE: u64 = 1_000_000;
const MATRIX_PAGE_SIZE: u64 = 20;
const MATRIX_MAX_PAGE_SIZE: u64 = 200;

// Path Marking flags from BMP_PATH_STATUS.
const NONSELECTED: u64 = 0x0004;
const FILTERED_INBOUND: u64 = 0x0100;
const FILTERED_OUTBOUND: u64 = 0x0200;

const PRE_IN: usize = 0;
const POST_IN: usize = 1;
const LOC_RIB: usize = 2;
const PRE_OUT: usize = 3;
const POST_OUT: usize = 4;
const STAGES: [&str; 5] = ["preIn", "postIn", "locRib", "preOut", "postOut"];
const FIELDS: [&str; 9] = [
    "origin",
    "asPath",
    "nextHop",
    "localPref",
    "med",
    "communities",
    "otc",
    "prefixSid",
    "labels",
];

fn stage(r: &Value) -> &'static str {
    match number(&r["ribType"]).and_then(|v| u8::try_from(v).ok()) {
        Some(rib_type::PRE_IN) => STAGES[PRE_IN],
        Some(rib_type::POST_IN) => STAGES[POST_IN],
        Some(rib_type::PRE_OUT) => STAGES[PRE_OUT],
        Some(rib_type::POST_OUT) => STAGES[POST_OUT],
        _ => STAGES[LOC_RIB],
    }
}

// QP shares the same IP prefix across multiple distinct DQPNs. The
// canonical identity must preserve an absent DQPN and the explicit 0/0.
fn qp_identity(route: &Value) -> Option<String> {
    if route["safi"] != safi::QP {
        return None;
    }
    let dqpn = match (route["dqpn"].as_u64(), route["dqpnBits"].as_u64()) {
        (Some(n), Some(bits)) => format!("{n}/{bits}"),
        (Some(n), None) => format!("{n}/unknown"),
        _ => "absent".to_owned(),
    };
    Some(format!(
        "qp:{}:{}/{};dqpn={dqpn}",
        route["afi"],
        route["ip"].as_str()?,
        route["mask"]
    ))
}

fn query(input: &str, state: &str) -> Result<(Value, Value)> {
    let mut filters = json!({"routeState":state});
    let (mode, normalized) = if let Ok(net) = input.parse::<IpNet>() {
        let prefix = net.trunc().to_string();
        filters["prefixFilter"] = json!(prefix);
        ("exact", prefix)
    } else if let Ok(ip) = input.parse::<IpAddr>() {
        let bits = if ip.is_ipv4() {
            u32::BITS as u8
        } else {
            u128::BITS as u8
        };
        let cidrs: Vec<_> = (0..=bits)
            .map(|n| IpNet::new(ip, n).unwrap().trunc().to_string())
            .collect();
        filters["prefixCidrs"] = json!(cidrs);
        ("covering", ip.to_string())
    } else {
        ensure!(
            !input
                .split_once('/')
                .is_some_and(|(ip, _)| ip.parse::<IpAddr>().is_ok()),
            "CIDR 前缀格式无效"
        );
        if let Some((afi, (net, dqpn))) = input
            .strip_prefix("qp:")
            .and_then(|s| s.split_once(':'))
            .and_then(|(afi, t)| Some((afi.parse::<u16>().ok()?, t.split_once(";dqpn=")?)))
        {
            let net = net.parse::<IpNet>()?.trunc();
            filters["afi"] = json!(afi);
            filters["safi"] = json!(safi::QP);
            filters["qpDisplayPrefix"] = if dqpn == "absent" {
                json!(net.to_string())
            } else {
                json!(format!("{net} · DQPN {dqpn}"))
            };
        } else if !input.is_empty() {
            filters["routeIdentityText"] = json!(input);
        }
        ("text", input.to_lowercase())
    };
    Ok((
        filters,
        json!({"input":input,"mode":mode,"matchType":mode,"normalized":normalized}),
    ))
}

pub(crate) fn lens(dbs: &[SourceFile], input: &Value, state: Option<&Value>) -> Result<Value> {
    let text = input
        .as_str()
        .or_else(|| {
            ["value", "input", "prefix", "ip", "query"]
                .iter()
                .find_map(|key| input[*key].as_str())
        })
        .unwrap_or("")
        .trim();
    ensure!(!text.is_empty(), "请输入有效的 Prefix、IP 或 NLRI 标识");
    let limit = number(&input["maxResults"])
        .unwrap_or(LENS_DEFAULT_RESULTS)
        .clamp(1, LENS_MAX_RESULTS) as usize;
    let state = state.and_then(Value::as_str).unwrap_or("active");
    let (filter, parsed) = query(text, state)?;
    let mut stages = STAGES
        .map(|s| (s, Vec::new()))
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    let mut clients = BTreeSet::new();
    let mut sessions = BTreeSet::new();
    let mut instances = BTreeSet::new();
    let (mut count, mut reported) = (0, 0);
    let truncated = routes::scan_lens(dbs, &filter, limit, |route, client, owner| {
        count += 1;
        reported += usize::from(!route["pathStatus"].is_null());
        let stage = stage(&route);
        let key = json!([route["sourceId"], route["ownerKey"]]).to_string();
        clients.insert(client["clientKey"].to_string());
        let loc = stage == "locRib";
        if loc {
            instances.insert(key.clone());
        } else {
            sessions.insert(key.clone());
        }
        let correlation = json!([
            key,
            route["afi"],
            route["safi"],
            route["routeKey"],
            route["routeState"]
        ])
        .to_string();
        let mut entry = json!({
            "id":format!("route-{}",id(&format!("{stage}{correlation}"))),"stage":stage,"matchType":parsed["mode"],
            "client":client,"vrfTableNames":owner["vrfTableNames"],"af":route["addrFamilyType"],
            "afi":route["afi"],"safi":route["safi"],"ribType":route["ribType"],
            "match":{"matchType":parsed["mode"],"displayPrefix":route["displayPrefix"],"prefixLength":route["mask"]},
            "correlationKey":correlation
        });
        if let Some(identity) = qp_identity(&route) {
            entry["match"]["routeIdentity"] = json!(identity);
        }
        entry["route"] = route;
        entry[if loc { "instance" } else { "session" }] = owner;
        stages.get_mut(stage).unwrap().push(entry);
        Ok(())
    })?;
    let mut diffs = json!({});
    let mut counts = json!({"total":0,"modified":0,"unchanged":0,"missingAfter":0,"missingAfterReported":0,"missingAfterInferred":0,"postOnly":0});
    for (direction, pre, post, flag) in [
        ("inbound", "preIn", "postIn", FILTERED_INBOUND),
        ("outbound", "preOut", "postOut", FILTERED_OUTBOUND),
    ] {
        let mut pairs = BTreeMap::<&str, [Option<&Value>; 2]>::new();
        for (idx, entries) in [&stages[pre], &stages[post]].iter().enumerate() {
            for entry in entries.iter() {
                pairs
                    .entry(entry["correlationKey"].as_str().unwrap())
                    .or_default()[idx] = Some(entry);
            }
        }
        let mut items = Vec::new();
        for (key, [before, after]) in pairs {
            let entry = before.or(after).unwrap();
            let a = before.map(|e| &e["route"]).unwrap_or(&Value::Null);
            let b = after.map(|e| &e["route"]).unwrap_or(&Value::Null);
            let mut changes = BTreeMap::new();
            if before.is_some() && after.is_some() {
                for field in FIELDS {
                    if a[field] != b[field] {
                        changes.insert(field, json!({"before":a[field],"after":b[field]}));
                    }
                }
            }
            let (status, counter, evidence, confidence, description) = if before.is_none() {
                (
                    "post-only",
                    "postOnly",
                    "observed",
                    "medium",
                    "仅观察到策略后路由。",
                )
            } else if after.is_none() {
                if number(&a["pathStatus"]).unwrap_or(0) & flag != 0 {
                    increment(&mut counts["missingAfterReported"]);
                    (
                        "missing-after",
                        "missingAfter",
                        "reported",
                        "high",
                        "设备上报了策略过滤标记。",
                    )
                } else {
                    increment(&mut counts["missingAfterInferred"]);
                    (
                        "missing-after",
                        "missingAfter",
                        "inferred",
                        "low",
                        "策略后路由缺失，尚无法确认过滤原因。",
                    )
                }
            } else if changes.is_empty() {
                (
                    "unchanged",
                    "unchanged",
                    "observed",
                    "high",
                    "策略前后路由属性一致。",
                )
            } else {
                (
                    "modified",
                    "modified",
                    "observed",
                    "high",
                    "策略前后路由属性有变化。",
                )
            };
            increment(&mut counts[counter]);
            increment(&mut counts["total"]);
            items.push(json!({"id":id(&format!("{direction}{key}")),"direction":direction,"status":status,
                "before":a,"after":b,"changes":changes,"changedFields":changes.keys().collect::<Vec<_>>(),
                "title":entry["route"]["displayPrefix"],"confidence":confidence,"evidenceType":evidence,"description":description,
                "context":{"prefix":entry["route"]["displayPrefix"],"peerIp":entry["session"]["sessionIp"],"peerAs":entry["session"]["sessionAs"]}}));
        }
        diffs[direction] = Value::Array(items);
    }
    let inferred = counts["missingAfterInferred"].clone();
    diffs["summary"] = counts;
    let stage_counts = STAGES
        .map(|s| (s, stages[s].len()))
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    let loc = stages["locRib"].len();
    let insights = json!([
        {"id":"marking","title":if reported==0 {"未观察到 Path Marking"}else{"设备上报了 Path Marking"},
            "description":format!("匹配路由中有 {reported} 条包含设备标记。"),"count":reported,"stage":"all",
            "evidenceType":if reported==0{"observational"}else{"reported"},"evidence":[]},
        {"id":"loc-rib","title":"Loc-RIB 观测","description":format!("当前快照包含 {loc} 条匹配的 Loc-RIB 路由。"),
            "evidenceType":"observational","count":loc,"stage":"locRib","evidence":[]}
    ]);
    Ok(
        json!({"query":parsed,"routeState":state,"stages":stages,"policyDiffs":diffs,"insights":insights,
        "summary":{"total":count,"clientCount":clients.len(),"peerCount":sessions.len(),"instanceCount":instances.len(),
        "reportedCount":reported,"observedCount":count,"inferredCount":inferred,"locRibObservedCount":loc,
        "stageCounts":stage_counts,"resultLimit":limit,"truncated":truncated},"generatedAt":now()}),
    )
}

fn increment(value: &mut Value) {
    *value = json!(number(value).unwrap_or_default() + 1);
}

pub(crate) fn assurance(dbs: &[SourceFile], filters: &Value, enabled: bool) -> Result<Value> {
    ensure!(enabled, "路由矩阵分析未开启");
    matrix(dbs, filters)
}

const CATEGORIES: [(&str, &str, u64); 5] = [
    ("inbound-gap", "入站阶段缺口", FILTERED_INBOUND),
    ("not-selected", "未进入 Loc-RIB", NONSELECTED),
    ("not-exported", "未生成出站路由", FILTERED_OUTBOUND),
    ("outbound-gap", "出站阶段缺口", FILTERED_OUTBOUND),
    ("multi-egress-inconsistent", "多出口属性不一致", 0),
];

#[derive(Default)]
struct Matrix {
    funnel: [usize; STAGES.len()],
    path_counts: [usize; STAGES.len()],
    categories: [usize; CATEGORIES.len()],
    total: usize,
    groups: usize,
    facets: BTreeMap<&'static str, BTreeMap<String, Value>>,
    issues: Vec<Value>,
}

fn accepts(filter: &Value, v: &str) -> bool {
    match filter {
        Value::String(s) => s.is_empty() || s.split(',').any(|item| item == v),
        Value::Array(a) => a.is_empty() || a.iter().any(|item| item == v),
        Value::Number(n) => n.to_string() == v,
        _ => true,
    }
}

fn matches_client(filter: &Value, client: &Value) -> bool {
    let key = client["clientKey"].as_str().unwrap_or("");
    if accepts(filter, key) {
        return true;
    }
    let Some(filter) = filter.as_str() else {
        return false;
    };
    let needle = filter.trim().to_lowercase();
    let field = |key: &str| client[key].as_str().unwrap_or("");
    [key, field("sysName"), field("localIp"), field("remoteIp")]
        .iter()
        .any(|s| s.to_lowercase().contains(&needle))
        || [("localIp", "localPort"), ("remoteIp", "remotePort")]
            .iter()
            .any(|&(address, port)| {
                format!("{}:{}", field(address), client[port])
                    .to_lowercase()
                    .contains(&needle)
            })
}

struct Entry {
    route: Value,
    client: Value,
    peer: Value,
    vrf: Value,
}

/// Keep an actual conflict in bounded evidence, including a differing
/// Add-Path value that would otherwise fall beyond the first 25 samples.
fn egress_difference(entries: &[&Entry], field: &str) -> Option<Value> {
    let mut by_peer = BTreeMap::<&str, Vec<&Entry>>::new();
    for e in entries {
        by_peer
            .entry(e.route["ownerKey"].as_str()?)
            .or_default()
            .push(e);
    }
    if by_peer.len() < MIN_EGRESS_PEERS {
        return None;
    }
    let peers = by_peer.into_values().collect::<Vec<_>>();
    let keys = peers
        .iter()
        .map(|paths| {
            paths
                .iter()
                .map(|p| p.route[field].to_string())
                .collect::<BTreeSet<_>>()
        })
        .collect::<Vec<_>>();
    let conflict = keys.iter().position(|set| *set != keys[0])?;
    let mut indexes = (0..peers.len().min(MAX_EVIDENCE_SAMPLES)).collect::<Vec<_>>();
    if conflict >= MAX_EVIDENCE_SAMPLES {
        indexes[MAX_EVIDENCE_SAMPLES - 1] = conflict;
    }
    let mut values = Vec::new();
    for i in indexes {
        let paths = &peers[i];
        let other = if i == 0 { conflict } else { 0 };
        let witness = keys[i].difference(&keys[other]).next();
        let mut path_values = Vec::new();
        let mut unique = BTreeSet::new();
        let mut samples = Vec::new();
        for p in paths {
            let v = &p.route[field];
            let key = v.to_string();
            let sample = json!({"pathId":p.route["pathId"],"value":v});
            let keep = Some(&key) == witness && !unique.contains(&key);
            if path_values.len() < MAX_EVIDENCE_SAMPLES {
                path_values.push(sample);
            } else if keep {
                path_values[MAX_EVIDENCE_SAMPLES - 1] = sample;
            }
            if unique.insert(key) {
                if samples.len() < MAX_EVIDENCE_SAMPLES {
                    samples.push(v);
                } else if keep {
                    samples[MAX_EVIDENCE_SAMPLES - 1] = v;
                }
            }
        }
        let peer = &paths[0].peer;
        values.push(json!({
            "peerIp":peer["ip"],"peerAs":peer["as"],"peer":peer,
            "pathCount":paths.len(),"pathValues":path_values,"pathValuesTruncated":paths.len()>MAX_EVIDENCE_SAMPLES,
            "valueCount":unique.len(),"valueTruncated":unique.len()>MAX_EVIDENCE_SAMPLES,
            "value":if samples.len()==1 {samples[0].clone()}else{json!(samples)}
        }));
    }
    Some(
        json!({"field":field,"values":values,"peerCount":peers.len(),"valuesTruncated":peers.len()>MAX_EVIDENCE_SAMPLES}),
    )
}

fn missing<'a>(before: &[&'a Entry], after: &[&Entry]) -> Vec<&'a Entry> {
    let seen = after
        .iter()
        .map(|entry| {
            (
                entry.route["ownerKey"].as_str(),
                number(&entry.route["pathId"]),
            )
        })
        .collect::<BTreeSet<_>>();
    before
        .iter()
        .copied()
        .filter(|entry| {
            !seen.contains(&(
                entry.route["ownerKey"].as_str(),
                number(&entry.route["pathId"]),
            ))
        })
        .collect()
}

impl Matrix {
    fn count(&mut self, key: &'static str, value: &str, label: &str) {
        let facet = self
            .facets
            .entry(key)
            .or_default()
            .entry(value.to_owned())
            .or_insert_with(|| json!({"value":value,"label":label,"count":0}));
        increment(&mut facet["count"]);
    }

    fn group(&mut self, entries: &[Entry], filters: &Value, offset: usize, size: usize) {
        let Some(first) = entries.first() else { return };
        self.groups += 1;
        let mut stages: [Vec<&Entry>; STAGES.len()] = Default::default();
        let mut peers = BTreeMap::new();
        for e in entries {
            let i = STAGES.iter().position(|s| *s == stage(&e.route)).unwrap();
            stages[i].push(e);
            if !e.peer.is_null() {
                peers.insert(e.route["ownerKey"].as_str().unwrap(), &e.peer);
            }
        }
        let mut presence = json!({});
        for (i, name) in STAGES.iter().enumerate() {
            self.funnel[i] += usize::from(!stages[i].is_empty());
            self.path_counts[i] += stages[i].len();
            presence[*name] = json!(stages[i].len());
        }
        for (idx, (category, label, flag)) in CATEGORIES.into_iter().enumerate() {
            let mut differences = Vec::new();
            // A category is indexed by the source stage of the transition.
            let evidence: Vec<&Entry> = match idx {
                PRE_IN | PRE_OUT => missing(&stages[idx], &stages[idx + 1]),
                POST_IN | LOC_RIB if stages[idx + 1].is_empty() => stages[idx].clone(),
                POST_OUT if stages[POST_OUT].len() >= MIN_EGRESS_PEERS => {
                    differences = FIELDS
                        .iter()
                        .filter_map(|name| egress_difference(&stages[POST_OUT], name))
                        .collect();
                    if differences.is_empty() {
                        continue;
                    }
                    stages[POST_OUT].clone()
                }
                _ => continue,
            };
            if evidence.is_empty() {
                continue;
            }
            self.categories[idx] += 1;
            if !accepts(&filters["category"], category) {
                continue;
            }
            let reported = evidence
                .iter()
                .any(|e| number(&e.route["pathStatus"]).unwrap_or_default() & flag != 0);
            let (kind, confidence, description) = if reported {
                (
                    "reported",
                    "high",
                    "设备 Path Marking 明确上报了该路径状态。",
                )
            } else if idx == POST_OUT {
                (
                    "observed",
                    "high",
                    "多个出口的 Post Adj-RIB-Out 路由属性不同。",
                )
            } else {
                (
                    "inferred",
                    "low",
                    "当前 BMP 快照缺少后续阶段观测，不能据此确定设备的选路或过滤原因。",
                )
            };
            self.count("evidenceTypes", kind, kind);
            self.total += 1;
            if self.total <= offset || self.issues.len() >= size {
                continue;
            }
            let egress;
            let issue_peers = if idx == POST_OUT {
                egress = stages[POST_OUT]
                    .iter()
                    .filter_map(|entry| Some((entry.route["ownerKey"].as_str()?, &entry.peer)))
                    .collect::<BTreeMap<_, _>>();
                &egress
            } else {
                &peers
            };
            let route = &first.route;
            let identity = json!([
                route["sourceId"],
                route["afi"],
                route["safi"],
                route["displayPrefix"],
                route["rdRaw"],
                first.vrf
            ])
            .to_string();
            let sample=evidence.iter().take(MAX_EVIDENCE_SAMPLES).map(|e|json!({
                "stage":stage(&e.route),"peer":e.peer,"entryId":e.route["routeId"],"pathId":e.route["pathId"],
                "pathStatus":e.route["pathStatus"],"pathStatusText":e.route["pathStatusText"]
            })).collect::<Vec<_>>();
            self.issues.push(json!({
                "id":id(&format!("{category}{identity}")),"category":category,"categoryLabel":label,"severity":"warning",
                "title":format!("{label} · {}",route["displayPrefix"].as_str().unwrap_or("")),
                "description":description,"confidence":confidence,"evidenceType":kind,"stagePresence":presence,
                "nlri":{"key":identity,"displayPrefix":route["displayPrefix"],"afi":route["afi"],"safi":route["safi"],
                    "af":route["addrFamilyType"],"afLabel":route["addrFamilyName"],"rd":route["rd"]},
                "client":first.client,"prefix":route["displayPrefix"],"vrfTableNames":first.vrf,"differences":differences,
                "peerCount":peers.len(),"peers":issue_peers.values().take(MAX_EVIDENCE_SAMPLES).collect::<Vec<_>>(),
                "evidenceCount":evidence.len(),"evidence":sample,
                "routeLensQuery":{"q":route["displayPrefix"],"state":route["routeState"]}}));
        }
    }
}

fn matrix(dbs: &[SourceFile], filters: &Value) -> Result<Value> {
    let page = number(&filters["page"])
        .unwrap_or(1)
        .clamp(1, MAX_MATRIX_PAGE) as usize;
    let size = number(&filters["pageSize"])
        .unwrap_or(MATRIX_PAGE_SIZE)
        .clamp(1, MATRIX_MAX_PAGE_SIZE) as usize;
    let offset = (page - 1) * size;
    let (query, _) = query(
        filters["query"].as_str().unwrap_or("").trim(),
        filters["routeState"].as_str().unwrap_or("active"),
    )?;
    let mut result = Matrix::default();
    let mut entries = Vec::new();
    let mut last = String::new();
    let scanned = routes::scan_assurance(
        dbs,
        &query,
        |client| matches_client(&filters["client"], client),
        |route, mut client, peer| {
            let source = client["clientKey"].as_str().unwrap_or("");
            let af = route["addrFamilyType"].to_string();
            let vrfs = &peer["vrfTableNames"];
            let mut names = vrfs
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>();
            if names.is_empty() {
                names.push("__global__")
            }
            if !(accepts(&filters["af"], &af)
                || accepts(
                    &filters["af"],
                    route["addrFamilyName"].as_str().unwrap_or(""),
                )
                || accepts(
                    &filters["af"],
                    &format!("{}|{}", route["afi"], route["safi"]),
                )
                || accepts(
                    &filters["af"],
                    &format!("{}/{}", route["afi"], route["safi"]),
                ))
                || !names.iter().any(|v| accepts(&filters["vrf"], v))
            {
                return Ok(());
            }
            result.count(
                "clients",
                source,
                client["sysName"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| client["remoteIp"].as_str().unwrap_or("")),
            );
            result.count(
                "addressFamilies",
                &af,
                route["addrFamilyName"].as_str().unwrap_or(""),
            );
            for name in names {
                result.count(
                    "vrfs",
                    name,
                    if name == "__global__" { "Global" } else { name },
                );
            }
            let identity = json!([
                source,
                route["afi"],
                route["safi"],
                route["displayPrefix"],
                route["rdRaw"],
                vrfs
            ])
            .to_string();
            if last != identity {
                result.group(&entries, filters, offset, size);
                entries.clear();
                last = identity;
            }
            client["key"] = client["clientKey"].clone();
            let owner = if stage(&route) == "locRib" {
                Value::Null
            } else {
                json!({"key":route["ownerKey"],"ip":peer["sessionIp"],"as":peer["sessionAs"],"sessionIp":peer["sessionIp"],"sessionAs":peer["sessionAs"]})
            };
            entries.push(Entry {
                route,
                client,
                peer: owner,
                vrf: vrfs.clone(),
            });
            Ok(())
        },
    )?;
    result.group(&entries, filters, offset, size);
    let funnel = STAGES
        .into_iter()
        .zip(result.funnel)
        .collect::<BTreeMap<_, _>>();
    let path_counts = STAGES
        .into_iter()
        .zip(result.path_counts)
        .collect::<BTreeMap<_, _>>();
    let categories = CATEGORIES
        .into_iter()
        .map(|(name, _, _)| name)
        .zip(result.categories)
        .collect::<BTreeMap<_, _>>();
    let mut facets = json!({"evidenceTypes":[]});
    for (key, values) in result.facets {
        facets[key] = Value::Array(values.into_values().collect());
    }
    facets["categories"]=Value::Array(CATEGORIES.into_iter().enumerate().map(|(i,(value,label,_))|
        json!({"value":value,"label":label,"count":result.categories[i]})).collect());
    Ok(
        json!({"filters":filters,"funnel":funnel,"issues":result.issues,
        "summary":{"uniqueNlriCount":result.groups,"issueCount":result.total,"stageCounts":funnel,
            "scannedPathCount":scanned,"filteredPathCount":result.path_counts.iter().sum::<usize>(),
            "categoryCounts":categories,"stagePathCounts":path_counts,
            "totalIssueCount":result.categories.iter().sum::<usize>(),"retainedIssueCount":result.total,"truncatedCategories":[],
            "clientCount":facets["clients"].as_array().map_or(0,Vec::len),"refreshPending":false},
        "facets":facets,"pagination":{"page":page,"pageSize":size,"total":result.total,
            "totalPages":result.total.div_ceil(size).max(1),"totalIssueCount":result.total,"truncated":false},
        "generatedAt":now()}),
    )
}
