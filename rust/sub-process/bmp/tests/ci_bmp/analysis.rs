use super::*;
use netnexus_routing::{Error, Protocol, Routing};
use std::collections::BTreeSet;

impl Lab {
    fn enable(&self, enabled: bool) {
        assert_eq!(
            self.call("setRouteAssuranceEnabled", vec![json!(enabled)]),
            json!({"enabled":enabled})
        );
    }
    fn matrix(&self, filters: Value) -> Value {
        self.call("getRouteAssurance", vec![filters])
    }
    fn lens(&self, query: &str) -> Value {
        self.call("getRouteLens", vec![json!(query), json!("active")])
    }
}

fn marked(p: Peer, route: BgpUpdate, marking: Option<u32>, vrf: &str) -> Vec<u8> {
    let bytes =
        bgp::encode_monitored_update(&route, &Context::default(), Default::default()).unwrap();
    Report {
        marking,
        vrf: Some(vrf),
        ..Default::default()
    }
    .encode(&p, &bytes)
    .unwrap()
}
fn at(address: &str, len: u8, pref: u32) -> BgpUpdate {
    let mut item = update(vec![Nlri::ip(address.parse().unwrap(), len).unwrap()]);
    item.attributes.local_pref = Some(pref);
    item
}
fn gap_count(result: &Value) -> u64 {
    result["summary"]["categoryCounts"]["inbound-gap"]
        .as_u64()
        .unwrap()
}
fn post() -> Peer {
    router(2, flags::POST_POLICY)
}
fn out(id: u8, post: bool) -> Peer {
    router(
        id,
        flags::ADJ_RIB_OUT | if post { flags::POST_POLICY } else { 0 },
    )
}

#[test]
fn bmp_monitor_ui_lifecycle() {
    let lab = Lab::new();
    let feed = lab.seed("monitor", remote(), 1);
    let old = lab.client("monitor");
    drop(feed);
    lab.online(0);
    let mut current = lab.seed("monitor", remote(), 2);
    let live = lab.call("getClient", vec![old.clone()]);
    assert_ne!(live["connectionId"], old["connectionId"]);
    assert_eq!(live["isOnline"], true);
    assert_eq!(live["sourceId"], old["sourceId"]);
    assert!(lab
        .call("getClient", vec![old["connectionKey"].clone()])
        .is_null());
    lab.enable(true);
    assert_eq!(lab.matrix(json!({}))["summary"]["uniqueNlriCount"], 2);
    assert_eq!(lab.lens("10.0.0.1")["summary"]["total"], 1);
    let before = lab.events("bmp:routeLensInvalidated").len();
    send(&mut current, &[announce(local(1), 0, 1, 100)]);
    wait(
        || lab.events("bmp:routeLensInvalidated").len(),
        |n| *n > before,
    );
    assert_eq!(lab.lens("10.0.0.1")["summary"]["total"], 2);
    lab.enable(false);
}

#[test]
fn bmp_route_analysis_identity() {
    let lab = Lab::new();
    let mut s = lab.connect("identity");
    lab.enable(true);
    s.write_all(&report(remote(), &update(qp_routes())))
        .unwrap();
    lab.count("active", 5);
    let list = lab.routes();
    let keys = list
        .iter()
        .map(|r| r["routeKey"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(keys.len(), 5);
    for key in keys {
        let lens = lab.lens(key);
        assert_eq!(lens["summary"]["total"], 1);
        assert_eq!(lens["stages"]["preIn"][0]["route"]["routeKey"], key);
    }
    let matrix = lab.matrix(json!({"af":"1/241"}));
    assert_eq!(matrix["summary"]["stagePathCounts"]["preIn"], 5);
    assert_eq!(matrix["summary"]["uniqueNlriCount"], 5);
    let covering = lab.lens("203.0.113.1");
    assert_eq!(covering["summary"]["total"], 5);
    let entries = rows(&covering["stages"]["preIn"]);
    assert_eq!(
        entries
            .iter()
            .map(|e| e["id"].as_str().unwrap())
            .collect::<BTreeSet<_>>()
            .len(),
        5
    );
    for suffix in ["absent", "0/0", "1/8", "2/8", "2/7"] {
        let identity = format!("qp:1:203.0.113.0/24;dqpn={suffix}");
        let lens = lab.lens(&identity);
        assert_eq!(lens["summary"]["total"], 1, "{identity}");
        assert_eq!(
            lens["stages"]["preIn"][0]["match"]["routeIdentity"],
            identity
        );
        assert_eq!(
            lab.matrix(json!({"query":identity}))["summary"]["uniqueNlriCount"],
            1
        );
    }
    let _other = lab.seed("second", remote(), 1);
    assert_eq!(lab.matrix(json!({}))["summary"]["clientCount"], 2);
}

#[test]
fn bmp_route_analysis_regressions() {
    let families = Lab::new();
    families.enable(true);
    let mut source = families.connect("families");
    let mut ipv6 = at("2001:db8::", 64, 100);
    ipv6.attributes.next_hop = Some("2001:db8::1".parse().unwrap());
    let vpn = Nlri {
        family: frames::VPNV4,
        rd: Some(frames::rd(1)),
        labels: vec![100, 200],
        prefix: Some(("198.51.100.0".parse().unwrap(), 24)),
        ..Default::default()
    };
    let mut before = update(vec![vpn.clone()]);
    before.attributes.communities = vec![4259840001, 4259840002];
    let flow = Nlri {
        family: Family {
            afi: bgp::afi::IPV4,
            safi: bgp::safi::FLOWSPEC,
        },
        raw: hex::decode("050118c00002").unwrap(),
        ..Default::default()
    };
    send(
        &mut source,
        &[
            report(remote(), &at("203.0.113.0", 24, 100)),
            report(remote(), &ipv6),
            report(remote(), &before),
            report(remote(), &update(vec![flow])),
        ],
    );
    finish_feed(&families, &mut source);
    assert_eq!(families.routes().len(), 4);
    for (af, afi, safi) in [
        ("1", 1, 1),
        ("2", 2, 1),
        ("1|128", 1, 128),
        ("1/128", 1, 128),
    ] {
        let filtered = families.matrix(json!({"af":af}));
        assert_eq!(filtered["summary"]["uniqueNlriCount"], 1);
        let issues = rows(&filtered["issues"]);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0]["nlri"]["afi"], afi);
        assert_eq!(issues[0]["nlri"]["safi"], safi);
        let label = &issues[0]["nlri"]["afLabel"];
        assert_eq!(
            families.matrix(json!({"af":label}))["summary"]["uniqueNlriCount"],
            1
        );
    }
    let mut after = before.clone();
    after.announced[0].labels.reverse();
    after.attributes.communities = vec![4259840002, 4259840001, 4259840002];
    send(
        &mut source,
        &[
            report(post(), &after),
            report(out(2, true), &before),
            report(out(3, true), &after),
        ],
    );
    finish_feed(&families, &mut source);
    let lens = families.lens("198.51.100.0/24");
    assert_eq!(
        lens["policyDiffs"]["inbound"][0]["changedFields"],
        json!(["labels"])
    );
    let differences = || families.matrix(json!({"category":"multi-egress-inconsistent"}));
    assert_eq!(
        differences()["issues"][0]["differences"][0]["field"],
        "labels"
    );
    after.announced[0] = vpn;
    source.write_all(&report(out(3, true), &after)).unwrap();
    finish_feed(&families, &mut source);
    assert_eq!(differences()["pagination"]["total"], 0);

    let lab = Lab::new();
    lab.enable(true);
    let mut s = lab.connect("egress");
    // The sole conflict sorts beyond the 25 retained witnesses.
    let mut batch = Vec::new();
    for id in 1..=30 {
        let mut route = at("203.0.113.0", 24, 100);
        route.attributes.next_hop =
            Some(Ipv4Addr::new(198, 51, 100, if id == 30 { 99 } else { 1 }).into());
        batch.push(report(out(id, true), &route));
    }
    send(&mut s, &batch);
    lab.count("active", 30);
    let result = lab.matrix(json!({"af":"1|1"}));
    assert_eq!(result["summary"]["uniqueNlriCount"], 1);
    let issue = &result["issues"][0];
    assert_eq!(issue["category"], "multi-egress-inconsistent");
    assert_eq!(issue["peerCount"], 30);
    assert_eq!(rows(&issue["peers"]).len(), 25);
    assert_eq!(rows(&issue["evidence"]).len(), 25);
    let diff = &issue["differences"][0];
    assert_eq!(diff["field"], "nextHop");
    assert_eq!(diff["peerCount"], 30);
    assert_eq!(diff["valuesTruncated"], true);
    assert_eq!(rows(&diff["values"]).len(), 25);
    for value in ["198.51.100.1", "198.51.100.99"] {
        assert!(rows(&diff["values"]).iter().any(|v| v["value"] == value));
    }
}

fn assurance_fixture(lab: &Lab) -> TcpStream {
    let mut s = lab.connect("assurance-router");
    let mut frames = Vec::new();
    let build = |id: u8, pref| at(&format!("10.{id}.0.0"), 24, pref);
    for id in 0..4 {
        frames.push(marked(
            remote(),
            build(id, 100),
            (id == 1).then_some(bmp::path_status::FILTERED_IN),
            "blue",
        ));
        if id != 1 {
            frames.push(marked(post(), build(id, 200), None, "blue"));
            frames.push(marked(local(1), build(id, 200), None, "blue"));
        }
    }
    for id in [2, 3] {
        frames.push(marked(out(id, false), build(0, 100), None, "blue"));
        let mut item = build(0, 100);
        item.attributes.next_hop = Some(Ipv4Addr::new(192, 0, 2, id).into());
        item.attributes.communities = vec![(65000 << 16) | (u32::from(id) * 100)];
        frames.push(marked(out(id, true), item, None, "blue"));
    }
    frames.push(marked(
        out(2, false),
        build(3, 100),
        Some(bmp::path_status::FILTERED_OUT),
        "blue",
    ));
    for (kind, p, flag) in [
        ("evpn-announce", remote(), None),
        ("bgp-ls-announce", post(), Some(4)),
    ] {
        let bmp::Body::RouteMonitoring { messages, .. } =
            bmp::decode_message(&history(kind)).unwrap().body
        else {
            panic!()
        };
        frames.push(
            Report {
                vrf: Some("blue"),
                marking: flag,
                ..Default::default()
            }
            .encode(&p, &messages[0])
            .unwrap(),
        );
    }
    send(&mut s, &frames);
    lab.count("active", 17);
    s
}

#[test]
fn bmp_route_assurance() {
    let lab = Lab::new();
    let _s = assurance_fixture(&lab);
    lab.enable(true);
    let result = lab.matrix(json!({}));
    assert_eq!(
        result["funnel"],
        json!({"preIn":5,"postIn":4,"locRib":3,"preOut":2,"postOut":1})
    );
    assert_eq!(result["summary"]["stageCounts"], result["funnel"]);
    assert_eq!(
        result["summary"]["stagePathCounts"],
        json!({"preIn":5,"postIn":4,"locRib":3,"preOut":3,"postOut":2})
    );
    assert_eq!(result["summary"]["uniqueNlriCount"], 6);
    assert_eq!(result["summary"]["clientCount"], 1);
    assert_eq!(
        result["summary"]["categoryCounts"],
        json!({"inbound-gap":2,"not-selected":1,"not-exported":1,"outbound-gap":1,"multi-egress-inconsistent":1})
    );
    let issues = rows(&result["issues"]);
    for (category, prefix, kind, confidence) in [
        ("inbound-gap", "10.1.0.0/24", "reported", "high"),
        ("not-exported", "10.2.0.0/24", "inferred", "low"),
        ("outbound-gap", "10.3.0.0/24", "reported", "high"),
        (
            "multi-egress-inconsistent",
            "10.0.0.0/24",
            "observed",
            "high",
        ),
    ] {
        let issue = issues
            .iter()
            .find(|i| i["prefix"] == prefix && i["category"] == category)
            .unwrap();
        assert_eq!(issue["evidenceType"], kind);
        assert_eq!(issue["confidence"], confidence);
        assert!(!rows(&issue["evidence"]).is_empty());
    }
    let inconsistent = issues
        .iter()
        .find(|i| i["category"] == "multi-egress-inconsistent")
        .unwrap();
    assert_eq!(
        rows(&inconsistent["differences"])
            .iter()
            .map(|v| v["field"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["nextHop", "communities"]
    );
    assert_eq!(
        lab.matrix(json!({"af":"25/70"}))["issues"][0]["evidenceType"],
        "inferred"
    );
    assert_eq!(
        lab.matrix(json!({"category":"not-selected"}))["issues"][0]["evidenceType"],
        "reported"
    );
    let page = lab.matrix(json!({"page":2,"pageSize":2}));
    assert_eq!(page["pagination"]["page"], 2);
    assert_eq!(page["pagination"]["total"], 6);
    assert_eq!(rows(&page["issues"]).len(), 2);
    assert_eq!(
        lab.matrix(json!({"vrf":"blue"}))["summary"]["uniqueNlriCount"],
        6
    );
    assert!(lab
        .try_call(
            "getRouteAssurance",
            vec![json!({"query":"10.0.0.0/not-a-mask"})]
        )
        .is_err());
}

fn stopped_error(method: &str, args: Vec<Value>) {
    let lab = Lab::stopped();
    let (_stop, rx) = tokio::sync::watch::channel(false);
    let host = Routing::settings(lab.root.path(), rx).unwrap();
    let error = lab
        .rt
        .block_on(host.request(Protocol::Bmp, method, args))
        .unwrap_err();
    let Error::Invalid(message) = error else {
        panic!("unexpected routing error")
    };
    assert_eq!(message, "BMP 未启动，请先启动 BMP 服务");
    assert!(!lab.files().exists());
}

#[test]
fn bmp_route_assurance_app() {
    stopped_error("getRouteAssurance", vec![json!({"routeState":"active"})]);
    stopped_error("setRouteAssuranceEnabled", vec![json!(true)]);
}

#[test]
fn bmp_route_lens_app() {
    stopped_error("getRouteLens", vec![json!("203.0.113.1"), json!("active")]);
}

#[test]
fn bmp_route_assurance_async_query() {
    let lab = Lab::new();
    let _s = lab.seed("async", remote(), 300);
    lab.enable(true);
    lab.rt.block_on(async {
        let query = lab
            .app
            .call("getRouteAssurance", vec![json!({"pageSize":25})]);
        let ready = lab.app.call("getPersistenceStatus", vec![]);
        let (first, status) = tokio::join!(query, ready);
        assert_eq!(status.unwrap()["ready"], true);
        let result = first.unwrap();
        assert_eq!(gap_count(&result), 300);
        assert_eq!(rows(&result["issues"]).len(), 25);
    });
    let page = lab.matrix(json!({"page":2,"pageSize":25}));
    assert_eq!(page["pagination"]["totalPages"], 12);
    assert_eq!(page["summary"]["stagePathCounts"]["preIn"], 300);
}

#[test]
fn bmp_route_assurance_incremental() {
    let lab = Lab::new();
    let mut s = lab.seed("incremental", remote(), 1);
    lab.enable(true);
    let result = || lab.matrix(json!({}));
    assert_eq!(gap_count(&result()), 1);
    send(&mut s, &[announce(post(), 0, 1, 100)]);
    lab.count("active", 2);
    assert_eq!(gap_count(&result()), 0);
    assert_eq!(result()["summary"]["categoryCounts"]["not-selected"], 1);
    send(&mut s, &[announce(local(0), 0, 1, 100)]);
    lab.count("active", 3);
    assert_eq!(result()["summary"]["categoryCounts"]["not-selected"], 0);
    assert_eq!(result()["summary"]["categoryCounts"]["not-exported"], 1);
    send(
        &mut s,
        &[
            withdraw(remote(), 0, 1),
            withdraw(post(), 0, 1),
            withdraw(local(0), 0, 1),
        ],
    );
    lab.count("active", 0);
    assert_eq!(result()["summary"]["issueCount"], 0);
    assert_eq!(result()["summary"]["stagePathCounts"]["preIn"], 0);
}

#[test]
fn bmp_route_assurance_performance() {
    let lab = Lab::new();
    let mut s = lab.connect("million-route-router");
    lab.enable(true);
    // A bounded CI sample of the five-stage benchmark, preserving the
    // displaced Pre-In range and the original one-half anomaly ratio.
    const PREFIXES: usize = 100;
    const DISPLACED: usize = PREFIXES / 2;
    let mut frames = Vec::new();
    for p in [remote(), post(), local(1), out(2, false), out(2, true)] {
        let pre = p.flags == flags::NONE;
        let routes = (0..PREFIXES)
            .map(|index| {
                let offset = if pre && index < DISPLACED {
                    PREFIXES + index
                } else {
                    index
                };
                Nlri::ip(Ipv4Addr::new(10, 0, 0, offset as u8).into(), 32).unwrap()
            })
            .collect();
        frames.push(marked(p, update(routes), None, "million-route-lab"));
    }
    send(&mut s, &frames);
    lab.count("active", PREFIXES * 5);
    let start = Instant::now();
    let page = lab.matrix(json!({"pageSize":25}));
    assert!(start.elapsed() < Duration::from_secs(15));
    for stage in ["preIn", "postIn", "locRib", "preOut", "postOut"] {
        assert_eq!(page["funnel"][stage], PREFIXES);
    }
    assert_eq!(gap_count(&page), DISPLACED as u64);
    assert_eq!(page["pagination"]["total"], DISPLACED);
    let second = lab.matrix(json!({"pageSize":25,"page":2}));
    assert_eq!(rows(&page["issues"]).len(), 25);
    assert_eq!(rows(&second["issues"]).len(), 25);
    assert_ne!(page["issues"][0]["id"], second["issues"][0]["id"]);
}

#[test]
fn bmp_route_assurance_persisted() {
    let mut lab = Lab::new();
    let s = lab.seed("persisted", remote(), 2);
    drop(s);
    lab.reopen();
    lab.enable(true);
    assert_eq!(gap_count(&lab.matrix(json!({"routeState":"stale"}))), 2);
    lab.start(json!({"threadCount":1}));
    let mut s = lab.seed("persisted", remote(), 1);
    for (state, n) in [("active", 1), ("stale", 1), ("all", 2)] {
        assert_eq!(gap_count(&lab.matrix(json!({"routeState":state}))), n);
    }
    send(&mut s, &[eor(remote())]);
    lab.count("all", 1);
    assert_eq!(gap_count(&lab.matrix(json!({"routeState":"all"}))), 1);
}

#[test]
fn bmp_route_assurance_persisted_delta() {
    let lab = Lab::new();
    let mut s = lab.seed("delta", remote(), 1);
    lab.enable(true);
    for (msg, active, gap, not_selected) in [
        (announce(post(), 0, 1, 100), 2, 0, 1),
        (withdraw(remote(), 0, 1), 1, 0, 1),
        (withdraw(post(), 0, 1), 0, 0, 0),
    ] {
        s.write_all(&msg).unwrap();
        lab.count("active", active);
        let result = lab.matrix(json!({}));
        assert_eq!(gap_count(&result), gap);
        assert_eq!(result["summary"]["scannedPathCount"], active);
        assert_eq!(
            result["summary"]["categoryCounts"]["not-selected"],
            not_selected
        );
    }
    // A change to an issue beyond page one must still update the facets.
    let counts = || {
        let matrix = lab.matrix(json!({"pageSize":1}));
        let mut counts = json!({});
        for entry in rows(&matrix["facets"]["evidenceTypes"]) {
            counts[entry["value"].as_str().unwrap()] = entry["count"].clone();
        }
        counts
    };
    let marked_prefix = |index| {
        marked(
            remote(),
            at(&ip(index).to_string(), 24, 100),
            Some(bmp::path_status::FILTERED_IN),
            "global",
        )
    };
    send(&mut s, &[marked_prefix(0), announce(remote(), 1, 1, 100)]);
    finish_feed(&lab, &mut s);
    assert_eq!(counts(), json!({"reported":1,"inferred":1}));
    for _ in 0..2 {
        s.write_all(&marked_prefix(1)).unwrap();
        finish_feed(&lab, &mut s);
        assert_eq!(counts(), json!({"reported":2}));
    }
    for (index, expected) in [(1, json!({"reported":1})), (0, json!({}))] {
        s.write_all(&withdraw(remote(), index, 1)).unwrap();
        finish_feed(&lab, &mut s);
        assert_eq!(counts(), expected);
    }
    assert_eq!(lab.matrix(json!({}))["summary"]["totalIssueCount"], 0);
}

#[test]
fn bmp_route_assurance_races() {
    let lab = Lab::new();
    let mut s = lab.seed("concurrent", remote(), 3);
    lab.enable(true);
    let query = lab.app.clone();
    let pending = lab.rt.spawn(async move {
        query
            .call("getRouteAssurance", vec![json!({})])
            .await
            .unwrap()
    });
    s.write_all(&withdraw(remote(), 0, 1)).unwrap();
    lab.count("all", 2);
    let snapshot = lab.rt.block_on(pending).unwrap();
    let n = gap_count(&snapshot);
    assert!([2, 3].contains(&n));
    assert_eq!(rows(&snapshot["issues"]).len(), n as usize);
    assert_eq!(snapshot["summary"]["uniqueNlriCount"], n);
    assert_eq!(gap_count(&lab.matrix(json!({}))), 2);
    lab.enable(false);
    assert!(lab.try_call("getRouteAssurance", vec![json!({})]).is_err());
}

#[test]
fn bmp_route_assurance_service() {
    let lab = Lab::new();
    let _s = lab.seed("matrix", remote(), 2);
    assert!(lab.try_call("getRouteAssurance", vec![json!({})]).is_err());
    assert!(lab
        .try_call("setRouteAssuranceEnabled", vec![json!({"enabled":true})])
        .is_err());
    lab.enable(true);
    let first = lab.matrix(json!({"pageSize":1}));
    let second = lab.matrix(json!({"pageSize":1,"page":2}));
    assert_eq!(first["pagination"]["total"], 2);
    assert_eq!(rows(&first["issues"]).len(), 1);
    assert_eq!(second["pagination"]["total"], 2);
    assert_ne!(first["issues"][0]["id"], second["issues"][0]["id"]);
    assert_eq!(
        lab.matrix(json!({"category":"not-exported"}))["pagination"]["total"],
        0
    );
    assert_eq!(
        lab.matrix(json!({"query":"10.0.0.1"}))["summary"]["uniqueNlriCount"],
        1
    );
    lab.enable(false);
    assert!(lab.try_call("getRouteAssurance", vec![json!({})]).is_err());
}

#[test]
fn bmp_route_assurance_stream() {
    let lab = Lab::new();
    let mut s = lab.connect("stream");
    lab.enable(true);
    let mut data = Vec::new();
    for (id, bits, n) in [
        (1, 0, 3),
        (1, flags::POST_POLICY, 2),
        (2, 0, 1),
        (2, flags::POST_POLICY, 1),
    ] {
        let routes = (113..113 + n)
            .map(|suffix| Nlri::ip(Ipv4Addr::new(203, 0, suffix, 0).into(), 24).unwrap())
            .collect();
        let p = peer(Ipv4Addr::new(198, 51, 100, id), 65000 + u32::from(id), bits);
        data.push(report(p, &update(routes)));
    }
    send(&mut s, &data);
    lab.count("all", 7);
    let mut cursor = Value::Null;
    let mut keys = BTreeSet::new();
    for _ in 0..4 {
        let page = lab.page(json!({"pageSize":2,"includeTotal":false,"cursor":cursor}));
        for r in rows(&page["list"]) {
            assert!(keys.insert(r["routeId"].clone().to_string()));
        }
        cursor = page["nextCursor"].clone();
    }
    assert!(cursor.is_null());
    assert_eq!(keys.len(), 7);
    let matrix = lab.matrix(json!({}));
    assert_eq!(matrix["summary"]["uniqueNlriCount"], 3);
    assert_eq!(matrix["summary"]["stagePathCounts"]["preIn"], 4);
    assert_eq!(matrix["summary"]["stagePathCounts"]["postIn"], 3);
    assert_eq!(matrix["summary"]["categoryCounts"]["not-selected"], 2);
    assert_eq!(gap_count(&matrix), 1);
}

#[test]
fn bmp_route_assurance_update_app() {
    let mut lab = Lab::new();
    lab.enable(true);
    let feed = lab.seed("updates", remote(), 1);
    let changed = wait(
        || lab.events("bmp:routeAssuranceInvalidated"),
        |v| !v.is_empty(),
    );
    assert_eq!(changed.last().unwrap()["reason"], "bmp-data-change");
    lab.app_shutdown();
    drop(feed);
    let stopped = lab.events("bmp:routeAssuranceInvalidated").len();
    lab.start(json!({"threadCount":1}));
    assert_eq!(lab.events("bmp:routeAssuranceInvalidated").len(), stopped);
    let _new = lab.seed("updates", remote(), 1);
    wait(
        || lab.events("bmp:routeAssuranceInvalidated").len(),
        |n| *n > stopped,
    );
}

#[test]
fn bmp_route_assurance_worker_cache() {
    let lab = Lab::new();
    lab.enable(true);
    let mut s = lab.seed("matrix-cache", remote(), 2);
    let snapshot = || lab.matrix(json!({"routeState":"active"}));
    let first = snapshot();
    assert_eq!(gap_count(&first), 2);
    assert_eq!(first["issues"], snapshot()["issues"]);
    send(&mut s, &[announce(post(), 0, 1, 100)]);
    lab.count("active", 3);
    assert_eq!(gap_count(&snapshot()), 1);
    send(&mut s, &[withdraw(post(), 0, 1)]);
    lab.count("active", 2);
    let final_result = snapshot();
    assert_eq!(gap_count(&final_result), 2);
    assert_eq!(final_result["summary"]["categoryCounts"]["not-selected"], 0);
    assert_eq!(final_result["issues"], first["issues"]);
}

#[test]
fn bmp_route_lens() {
    let lab = Lab::new();
    let mut s = lab.connect("router-a");
    let peer_for = |bits| peer(Ipv4Addr::new(198, 51, 100, 1), 65001, bits);
    let before = peer_for(flags::NONE);
    let after = peer_for(flags::POST_POLICY);
    let prefix = |pref| at("10.0.0.0", 8, pref);
    let mut updates = vec![
        marked(before, prefix(100), None, "route-blue"),
        report(after, &prefix(200)),
        report(peer_for(flags::ADJ_RIB_OUT), &prefix(100)),
        report(
            peer_for(flags::ADJ_RIB_OUT | flags::POST_POLICY),
            &prefix(100),
        ),
        marked(
            local(0),
            prefix(200),
            Some(bmp::path_status::BEST),
            "global",
        ),
        report(before, &at("10.1.0.0", 16, 150)),
        marked(
            before,
            at("10.2.0.0", 16, 150),
            Some(bmp::path_status::FILTERED_IN),
            "global",
        ),
        report(before, &at("10.4.5.6", 24, 100)),
    ];
    for (ip, len) in [("2001:db8::", 32), ("2001:db8:1::", 48)] {
        let mut r = at(ip, len, 100);
        r.attributes.next_hop = Some("2001:db8::1".parse().unwrap());
        updates.push(report(before, &r));
    }
    send(&mut s, &updates);
    lab.count("active", 10);
    let exact = lab.lens("10.0.1.1/8");
    assert_eq!(exact["query"]["mode"], "exact");
    assert_eq!(exact["query"]["normalized"], "10.0.0.0/8");
    assert_eq!(
        exact["summary"]["stageCounts"],
        json!({"preIn":1,"postIn":1,"locRib":1,"preOut":1,"postOut":1})
    );
    assert_eq!(exact["summary"]["total"], 5);
    assert_eq!(exact["summary"]["clientCount"], 1);
    assert_eq!(exact["summary"]["peerCount"], 1);
    assert_eq!(exact["summary"]["reportedCount"], 1);
    assert_eq!(exact["stages"]["locRib"][0]["ribType"], "loc-rib");
    assert_eq!(exact["stages"]["preIn"][0]["route"]["localPref"], 100);
    assert_eq!(
        exact["stages"]["preIn"][0]["vrfTableNames"],
        json!(["route-blue"])
    );
    let diff = &exact["policyDiffs"]["inbound"][0];
    assert_eq!(diff["status"], "modified");
    assert_eq!(diff["context"]["peerAs"], 65001);
    assert_eq!(
        diff["changes"]["localPref"],
        json!({"before":100,"after":200})
    );
    assert_eq!(exact["policyDiffs"]["outbound"][0]["status"], "unchanged");
    let covering = lab.lens("10.1.2.3");
    assert_eq!(covering["query"]["mode"], "covering");
    assert_eq!(covering["summary"]["total"], 6);
    assert_eq!(lab.lens("2001:db8:1::1")["summary"]["total"], 2);
    for (input, evidence, confidence) in [
        ("10.1.0.0/16", "inferred", "low"),
        ("10.2.0.0/16", "reported", "high"),
    ] {
        let diff = &lab.lens(input)["policyDiffs"]["inbound"][0];
        assert_eq!(diff["status"], "missing-after");
        assert_eq!(diff["evidenceType"], evidence);
        assert_eq!(diff["confidence"], confidence);
        assert_eq!(diff["changedFields"], json!([]));
    }
    for bad in ["", "10.0.0.0/not-a-mask", "10.0.0.0/33"] {
        assert!(lab.try_call("getRouteLens", vec![json!(bad)]).is_err());
    }
    let limited = lab.call(
        "getRouteLens",
        vec![json!({"query":"10.1.2.3","maxResults":2})],
    );
    assert_eq!(limited["summary"]["total"], 2);
    assert_eq!(limited["summary"]["truncated"], true);
}

// Additional assertions from bmp_route_assurance.js and bmp_route_assurance_persisted.js.
#[test]
fn bmp_route_assurance_filters_and_evidence() {
    let lab = Lab::new();
    let _s = assurance_fixture(&lab);
    lab.enable(true);
    let client = lab.client("assurance-router");
    for filter in [
        "assurance-router".to_owned(),
        " ASSURANCE-RoU ".to_owned(),
        client["clientKey"].as_str().unwrap().to_owned(),
        format!(
            "{}:{}",
            client["remoteIp"].as_str().unwrap(),
            client["remotePort"]
        ),
    ] {
        let result = lab.matrix(json!({"client":filter,"vrf":"blue","page":2,"pageSize":2}));
        assert_eq!(result["summary"]["uniqueNlriCount"], 6, "{filter}");
        assert_eq!(result["summary"]["scannedPathCount"], 17);
        assert_eq!(result["summary"]["filteredPathCount"], 17);
        assert_eq!(result["pagination"]["pageSize"], 2);
        assert_eq!(result["pagination"]["total"], 6);
        assert_eq!(rows(&result["issues"]).len(), 2);
    }
    let result = lab.matrix(json!({"client":"absent-router"}));
    assert_eq!(result["summary"]["scannedPathCount"], 0);
    assert_eq!(result["summary"]["filteredPathCount"], 0);
    let evpn = lab.matrix(json!({"af":"25/70"}));
    assert_eq!(evpn["summary"]["scannedPathCount"], 17);
    assert_eq!(evpn["summary"]["filteredPathCount"], 1);
    assert_eq!(evpn["issues"][0]["confidence"], "low");
    assert!(evpn["issues"][0]["description"]
        .as_str()
        .unwrap()
        .contains("不能据此确定"));
    let result = lab.matrix(json!({}));
    let issues = rows(&result["issues"]);
    let inbound = issues
        .iter()
        .find(|x| x["prefix"] == "10.1.0.0/24")
        .unwrap();
    assert!(inbound["description"]
        .as_str()
        .unwrap()
        .contains("Path Marking"));
    assert!(!issues
        .iter()
        .any(|x| x["prefix"] == "10.3.0.0/24" && x["category"] == "not-exported"));
    assert!(issues.iter().all(|x| !rows(&x["evidence"]).is_empty()));
    let inconsistent = issues
        .iter()
        .find(|x| x["category"] == "multi-egress-inconsistent")
        .unwrap();
    assert_eq!(rows(&inconsistent["peers"]).len(), 2);
    let error = lab
        .try_call(
            "getRouteAssurance",
            vec![json!({"query":"10.0.0.0/not-a-mask"})],
        )
        .unwrap_err();
    assert!(error.to_string().contains("CIDR 前缀格式无效"));
}

#[test]
fn bmp_route_assurance_global_bulk() {
    let lab = Lab::new();
    let mut s = lab.connect("bulk-client");
    lab.enable(true);
    let p = peer(Ipv4Addr::new(198, 51, 100, 200), 65100, flags::NONE);
    let mut batch = vec![up(p)];
    for first in (0..2005).step_by(500) {
        let routes = (first..(first + 500).min(2005))
            .map(|i| {
                Nlri::ip(
                    Ipv4Addr::new(172, (i / 256) as u8, (i % 256) as u8, 0).into(),
                    24,
                )
                .unwrap()
            })
            .collect();
        batch.push(report(p, &update(routes)));
    }
    send(&mut s, &batch);
    lab.count("active", 2005);
    let result = lab.matrix(json!({"vrf":"__global__"}));
    assert_eq!(result["funnel"]["preIn"], 2005);
    assert_eq!(result["summary"]["scannedPathCount"], 2005);
    assert_eq!(result["summary"]["filteredPathCount"], 2005);
    assert!(rows(&result["facets"]["vrfs"])
        .iter()
        .any(|v| v["value"] == "__global__" && v["label"] == "Global"));
}

#[test]
fn bmp_route_assurance_scans_before_state_filtering() {
    let lab = Lab::new();
    let s = lab.seed("persisted", remote(), 2);
    drop(s);
    lab.online(0);
    let _s = lab.seed("persisted", remote(), 1);
    lab.enable(true);
    let result = lab.matrix(json!({"page":1,"pageSize":25}));
    assert_eq!(result["summary"]["scannedPathCount"], 2);
    assert_eq!(result["summary"]["filteredPathCount"], 1);
    assert_eq!(gap_count(&result), 1);
}

#[test]
fn bmp_route_assurance_egress_identity() {
    let lab = Lab::new();
    let mut s = lab.connect("add-path-client");
    lab.enable(true);
    let egress = peer(
        Ipv4Addr::new(198, 51, 100, 201),
        65101,
        flags::ADJ_RIB_OUT | flags::POST_POLICY,
    );
    let make_open = |id, mode| {
        let param = bgp::Open {
            router_id: id,
            families: vec![V4],
            add_path: vec![(V4, mode)],
            four_octet_asns: true,
            ..Default::default()
        };
        param
            .encode_packed(65000, &param.capabilities().unwrap())
            .unwrap()
    };
    let start = bmp::encode::peer_up(
        &egress,
        ROUTER_ID.into(),
        bgp::DEFAULT_PORT,
        50000,
        &make_open(ROUTER_ID, bgp::add_path::SEND),
        &make_open(egress.bgp_identifier, bgp::add_path::RECEIVE),
        None,
    )
    .unwrap();
    s.write_all(&start).unwrap();
    for path in [1_u8, 2] {
        let mut item = at("198.18.0.0", 24, 100);
        item.announced[0].path_id = Some(path.into());
        item.attributes.next_hop = Some(Ipv4Addr::new(192, 0, 2, path).into());
        let msg = bgp::encode_monitored_update(
            &item,
            &Context {
                add_path: vec![V4],
                ..Default::default()
            },
            Default::default(),
        )
        .unwrap();
        s.write_all(&rm(egress, msg)).unwrap();
    }
    lab.count("active", 2);
    let result = lab.matrix(json!({}));
    assert_eq!(
        result["summary"]["categoryCounts"]["multi-egress-inconsistent"],
        0
    );
    assert_eq!(result["summary"]["stagePathCounts"]["postOut"], 2);
    assert_eq!(result["funnel"]["postOut"], 1);
    // Evidence must only name the two egress peers even with a distinct ingress.
    let item = at("198.18.0.0", 24, 100);
    send(
        &mut s,
        &[report(remote(), &item), report(out(3, true), &item)],
    );
    lab.count("active", 4);
    let result = lab.matrix(json!({"category":"multi-egress-inconsistent"}));
    assert_eq!(result["pagination"]["total"], 1);
    let peers = rows(&result["issues"][0]["peers"]);
    assert_eq!(peers.len(), 2);
    for address in ["198.51.100.201", "192.0.2.3"] {
        assert!(peers.iter().any(|p| p["ip"] == address));
    }
}
