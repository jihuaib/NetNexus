use super::*;
use bmp::rib_counter as counters;

fn expire(lab: &Lab, name: &str, scope: Option<&str>) {
    // The minimum configured timeout is a minute. Backdate the real
    // deadline in our disposable database and let the collector sweep it.
    let db = Connection::open(lab.db_path(name)).unwrap();
    assert!(
        db.execute(
            "UPDATE epochs SET started=1 WHERE started IS NOT NULL AND (?1 IS NULL OR scope=?1)",
            [scope]
        )
        .unwrap()
            > 0
    );
}

#[test]
fn bmp_cross_client_sweep_isolation() {
    let lab = Lab::new();
    let a = lab.seed("a", remote(), 1);
    let b = lab.seed("b", remote(), 1);
    drop((a, b));
    lab.online(0);
    let _a = lab.connect("a");
    let _b = lab.connect("b");
    expire(&lab, "b", None);
    lab.count("all", 1);
    let left = lab.routes().remove(0);
    assert_eq!(left["sourceId"], lab.client("a")["sourceId"]);
    assert_eq!(left["routeState"], "stale");
    assert_eq!(
        scalar(
            &lab.db("b"),
            "SELECT count(*) FROM epochs WHERE reason='reconnect-refresh-timeout'"
        ),
        1
    );
}

#[test]
fn bmp_detailed_stale_purge() {
    for p in [remote(), local(100)] {
        let lab = Lab::new();
        let mut s = lab.seed("sparse", p, 80);
        send(&mut s, &[up(p), announce(p, 10, 40, 250)]);
        lab.count("active", 40);
        send(&mut s, &[up(p), announce(p, 15, 20, 400)]);
        lab.count("active", 20);
        let db = lab.db("sparse");
        assert_eq!(scalar(&db, "SELECT count(*) FROM history"), 2);
        let before = lab.routes();
        assert_eq!(
            before.iter().filter(|r| r["routeState"] == "stale").count(),
            60
        );
        let stale = before.iter().find(|r| r["routeState"] == "stale").unwrap();
        assert_eq!(lab.detail(stale), *stale);
        assert_eq!(lab.purge(stale), 60);
        let expected = before
            .iter()
            .filter(|r| r["routeState"] == "active")
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(lab.routes(), expected);
        assert!(lab.detail(stale).is_null());
        assert_eq!(scalar(&db, "SELECT count(*) FROM history"), 0);
        consistent(&db);
    }
}

#[test]
fn bmp_epoch_aging() {
    let lab = Lab::new();
    let mut s = lab.seed("epoch", remote(), 2);
    send(
        &mut s,
        &[
            up(remote()),
            announce(local(100), 0, 1, 100),
            down(local(100)),
        ],
    );
    lab.count("stale", 3);
    let all = lab.routes();
    for r in &all[..2] {
        assert_eq!(r["currentEpoch"], 2);
        assert_eq!(r["staleReason"], "peer-up");
        assert_eq!(r["scopeState"], "syncing");
        assert!(r["staleAt"].is_string());
    }
    assert_eq!(all[2]["staleReason"], "loc-rib-peer-down");
    send(&mut s, &[announce(remote(), 0, 1, 200), eor(remote())]);
    lab.count("all", 2);
    let row = lab.routes().remove(0);
    assert_eq!(row["currentEpoch"], row["eorEpoch"]);
    assert_eq!(row["scopeState"], "ready");
    assert!(row["staleReason"].is_null());
}

#[test]
fn bmp_manual_stale_purge() {
    let lab = Lab::new();
    let mut s = lab.seed("purge", remote(), 150);
    send(&mut s, &[up(remote()), announce(remote(), 0, 10, 100)]);
    lab.count("active", 10);
    let row = lab.routes().remove(0);
    let before = lab.events("bmp:routeAssuranceInvalidated").len();
    assert_eq!(lab.purge(&row), 140);
    assert!(lab.events("bmp:routeAssuranceInvalidated").len() > before);
    let update = lab.events("bmp:routeUpdate").pop().unwrap();
    assert_eq!(update["sourceId"], row["sourceId"]);
    assert_eq!(update["scopeId"], row["scopeId"]);
    assert_eq!(update["changedCount"], 140);
    assert_eq!(lab.purge(&row), 0);
    lab.count("active", 10);
}

#[test]
fn bmp_manual_stale_purge_sqlite() {
    let lab = Lab::new();
    let mut a = lab.seed("a", remote(), 6);
    let b = lab.seed("b", remote(), 6);
    send(&mut a, &[up(local(1)), announce(local(1), 0, 6, 100)]);
    lab.count("active", 18);
    drop((a, b));
    lab.online(0);
    let snapshot = |name: &str| lab.page(json!({"sourceId":lab.client(name)["sourceId"]}));
    let before = snapshot("b");
    assert_eq!(before["total"], 6);
    let peer = snapshot("a")["list"][0].clone();
    assert_eq!(lab.purge(&peer), 6);
    let instance = snapshot("a")["list"][0].clone();
    assert_eq!(instance["scopeKind"], "loc-rib");
    assert_eq!(lab.purge(&instance), 6);
    assert_eq!(snapshot("a")["total"], 0);
    assert_eq!(snapshot("b"), before);
    consistent(&lab.db("a"));
}

#[test]
fn bmp_mock_loc_rib_lifecycle() {
    let lab = Lab::new();
    let mut s = lab.open();
    let data = scenarios::full(1)
        .unwrap()
        .into_iter()
        .flat_map(|(_, packet)| packet)
        .collect::<Vec<_>>();
    s.write_all(&data).unwrap();
    finish_feed(&lab, &mut s);
    let client = lab.client("demo-bmp-router");
    let stats = lab.call("getBgpStatisticsReports", vec![client.clone()]);
    let reports = rows(&stats)
        .iter()
        .filter(|r| r["session"]["sessionIp"] == "192.0.2.2" && r["session"]["sessionAs"] == 65000)
        .collect::<Vec<_>>();
    assert_eq!(reports.len(), 4);
    for (rib, value) in [(1, 1), (2, 0), (4, 3), (5, 2)] {
        let report = reports.iter().find(|r| r["ribType"] == rib).unwrap();
        let items = rows(&report["statistics"]);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["value"], value);
        assert_eq!(items[1]["value"], value);
        assert_eq!(items[0]["valueHex"].as_str().unwrap().len(), 16);
        assert_eq!(items[1]["valueHex"].as_str().unwrap().len(), 22);
    }
    let loc = lab.call("getBgpInstanceStatisticsReports", vec![client.clone()]);
    assert_eq!(rows(&loc).len(), 4);
    for (rd, n) in [
        ("0:0", 10),
        ("65000:100", 1),
        ("65000:102", 2),
        ("65000:120", 4),
    ] {
        let report = rows(&loc)
            .iter()
            .find(|r| r["instance"]["instanceRd"] == rd)
            .unwrap();
        assert_eq!(report["statistics"][0]["value"], n);
        if rd == "65000:102" {
            assert_eq!(report["statistics"][1]["safi"], 1);
            assert_eq!(report["statistics"][2]["safi"], 4);
        }
    }
    let instances = lab.call("getBgpInstances", vec![client]);
    let global = rows(&instances)
        .iter()
        .find(|r| r["instanceRd"] == "0:0" && r["addrFamilyType"] == 1)
        .unwrap();
    let scope = &global["routeScopes"][0];
    assert_eq!(scope["scopeState"], "ready");
    assert_eq!(scope["currentEpoch"], scope["eorEpoch"]);
    assert!(scope["staleReason"].is_null());
    let routes = lab.page(json!({"scopeId":scope["scopeId"]}));
    assert_eq!(routes["total"], 10);
    assert!(rows(&routes["list"])
        .iter()
        .all(|r| r["routeState"] == "active" && r["ribEpoch"] == scope["currentEpoch"]));
    for ip in ["10.30.0.0", "198.51.101.0", "198.51.102.0"] {
        assert!(rows(&routes["list"]).iter().any(|r| r["ip"] == ip));
    }
}

#[test]
fn bmp_mock_non_ip_lifecycle() {
    let lab = Lab::new();
    let mut s = lab.open();
    let mut first = None;
    for (name, frame) in scenarios::history().unwrap() {
        s.write_all(&frame).unwrap();
        if ["evpn", "bgp-ls", "flowspec"]
            .iter()
            .any(|k| name.contains(k))
        {
            finish_feed(&lab, &mut s);
            let routes = lab.routes();
            let non_ip = routes.iter().filter(|r| r["safi"] != 1).collect::<Vec<_>>();
            if name.ends_with("-announce") {
                assert_eq!(non_ip.len(), 1);
                let row = non_ip[0];
                let expected = if name.contains("evpn") {
                    "aabbccddee2920c0000233"
                } else if name.contains("bgp-ls") {
                    "010300040afa0001"
                } else {
                    "0118c612fd038106059101bb"
                };
                assert!(row["rawNlri"].as_str().unwrap().contains(expected));
                first = Some(row.clone());
            } else if name.ends_with("-replace") {
                assert_eq!(non_ip.len(), 1);
                let old = first.take().unwrap();
                assert_eq!(old["routeId"], non_ip[0]["routeId"]);
                assert_eq!(old["routeKey"], non_ip[0]["routeKey"]);
                assert_ne!(old["localPref"], non_ip[0]["localPref"]);
            } else {
                assert!(non_ip.is_empty());
            }
        }
    }
    let db = lab.db("netnexus-history-fixture");
    assert_eq!(
        scalar(
            &db,
            "SELECT count(*) FROM epochs WHERE state='ready' AND epoch=eor"
        ),
        4
    );
    assert_eq!(lab.routes()[0]["ip"], "198.18.251.0");
    assert_eq!(lab.status()["writeFailures"], 0);
}

#[test]
fn bmp_persistence_stale_purge() {
    let lab = Lab::new();
    let mut s = lab.seed("scopes", remote(), 12);
    let post = router(2, flags::POST_POLICY);
    send(
        &mut s,
        &[announce(post, 0, 10, 100), announce(local(2), 0, 6, 100)],
    );
    lab.count("active", 28);
    drop(s);
    lab.online(0);
    let stale = lab.routes();
    for (row, count) in [(&stale[0], 12), (&stale[12], 10), (&stale[22], 6)] {
        assert_eq!(lab.purge(row), count);
        assert_eq!(lab.page(json!({"scopeId":row["scopeId"]}))["total"], 0);
        consistent(&lab.db("scopes"));
    }
    assert!(lab
        .try_call(
            "purgeStaleBgpRoutes",
            vec![lab.client("scopes"), json!({}), json!(1), json!(1)]
        )
        .is_err());
    lab.count("all", 0);
}

#[test]
fn bmp_persistence_sweep_scheduler() {
    let lab = Lab::new();
    let mut s = lab.seed("sweep", remote(), 2);
    let db = lab.db("sweep");
    assert_eq!(
        scalar(&db, "SELECT count(*) FROM epochs WHERE started IS NOT NULL"),
        1
    );
    send(&mut s, &[eor(remote())]);
    wait(
        || scalar(&db, "SELECT count(*) FROM epochs WHERE started IS NOT NULL"),
        |n| *n == 0,
    );
    drop(s);
    lab.online(0);
    assert_eq!(
        scalar(&db, "SELECT count(*) FROM epochs WHERE started IS NOT NULL"),
        0
    );
    let _reconnected = lab.connect("sweep");
    assert_eq!(
        scalar(&db, "SELECT count(*) FROM epochs WHERE started IS NOT NULL"),
        1
    );
    expire(&lab, "sweep", None);
    lab.count("all", 0);
    assert_eq!(
        scalar(&db, "SELECT count(*) FROM epochs WHERE started IS NOT NULL"),
        0
    );
}

#[test]
fn bmp_persistence_topology() {
    let mut lab = Lab::new();
    let mut s = lab.seed("topology", remote(), 3);
    send(&mut s, &[up(local(100)), announce(local(100), 0, 2, 100)]);
    lab.count("active", 5);
    let client = lab.client("topology");
    assert_eq!(client["persistentSourceId"], client["sourceId"]);
    assert_eq!(client["persistentConnectionId"], client["connectionId"]);
    let owners = |lab: &Lab, method: &str| lab.call(method, vec![client.clone()]);
    let sessions = owners(&lab, "getBgpSessions");
    let instances = owners(&lab, "getBgpInstances");
    assert_eq!(
        sessions[0]["routeSummary"],
        json!({"active":3,"stale":0,"total":3})
    );
    assert_eq!(instances[0]["routeSummary"]["active"], 2);
    lab.reopen();
    for (method, live) in [("getBgpSessions", sessions), ("getBgpInstances", instances)] {
        let restored = owners(&lab, method);
        assert_eq!(
            restored[0]["routeScopes"][0]["persistentScopeId"],
            live[0]["routeScopes"][0]["scopeId"]
        );
        assert_eq!(restored[0]["isOnline"], false);
        assert_eq!(
            restored[0]["routeSummary"]["stale"],
            live[0]["routeSummary"]["active"]
        );
    }
}

#[test]
fn bmp_persistence_worker_e2e() {
    let mut lab = Lab::new();
    let mut s = lab.open();
    s.write_all(&all_frames()).unwrap();
    finish_feed(&lab, &mut s);
    let before = lab.routes();
    assert!(before.len() > 50);
    assert!(before.iter().any(|r| r["scopeKind"] == "loc-rib"));
    assert!(before.iter().any(|r| r["scopeKind"] == "peer"));
    let client = lab.clients()[0].clone();
    assert_eq!(client["isOnline"], true);
    assert_eq!(rows(&lab.clients()).len(), 1);
    let live = lab.call("getClient", vec![client.clone()]);
    assert_eq!(live["persistentSourceId"], client["persistentSourceId"]);
    assert_eq!(live["remoteIp"], client["remoteIp"]);
    assert_eq!(live["isOnline"], true);
    assert_eq!(lab.status()["ready"], true);
    assert_eq!(lab.status()["journalMode"], "wal");
    for (kind, method) in [("peer", "getBgpSessions"), ("loc-rib", "getBgpInstances")] {
        let row = before
            .iter()
            .find(|v| v["scopeKind"] == kind && v["afi"] == 1 && v["safi"] == 1)
            .unwrap();
        let owners = lab.call(method, vec![client.clone()]);
        let owner = rows(&owners)
            .iter()
            .find(|o| o["persistentOwnerKey"] == row["ownerKey"])
            .unwrap();
        assert!(owner.get("bgpRoutes").is_none());
        assert!(owner["routeSummary"]["total"].as_u64().unwrap() >= 1);
        assert_eq!(
            lab.detail(row)["persistentRouteId"],
            row["persistentRouteId"]
        );
        let lens = lab.call("getRouteLens", vec![row["displayPrefix"].clone()]);
        assert!(lens["summary"]["total"].as_u64().unwrap() > 0);
    }
    lab.call("setRouteAssuranceEnabled", vec![json!(true)]);
    let analysis = lab.call("getRouteAssurance", vec![json!({"routeState":"active"})]);
    assert_eq!(
        analysis["summary"]["scannedPathCount"],
        before
            .iter()
            .filter(|r| r["routeState"] == "active")
            .count()
    );
    lab.reopen();
    let after = lab.routes();
    assert_eq!(before.len(), after.len());
    for (a, b) in before.iter().zip(after.iter()) {
        assert_eq!(a["routeId"], b["routeId"]);
        assert_eq!(a["scopeId"], b["scopeId"]);
        assert_eq!(a["routeKey"], b["routeKey"]);
        assert_eq!(b["routeState"], "stale");
    }
    assert_eq!(lab.clients()[0]["isOnline"], false);
    consistent(&lab.db("demo-bmp-router"));
}

#[test]
fn bmp_reconnect_no_eor_timeout() {
    let lab = Lab::new();
    let mut s = lab.seed("reconnect", remote(), 2);
    send(&mut s, &[up(local(2)), announce(local(2), 0, 2, 100)]);
    lab.count("active", 4);
    drop(s);
    lab.online(0);
    let _silent = lab.connect("reconnect");
    lab.count("stale", 4);
    expire(&lab, "reconnect", None);
    lab.count("all", 0);
    for name in ["bmp:routeUpdate", "bmp:instanceRouteUpdate"] {
        let events = wait(|| lab.events(name), |v| v.iter().any(|e| e["type"] == 0));
        assert_eq!(events.last().unwrap()["changedCount"], 2);
    }
}

#[test]
fn bmp_reconnect_scope_timeout() {
    let lab = Lab::new();
    let mut s = lab.seed("scope-timeout", remote(), 1);
    send(&mut s, &[announce(local(2), 0, 1, 100)]);
    lab.count("active", 2);
    drop(s);
    lab.online(0);
    let stale = lab.routes();
    assert!(stale.iter().all(|r| r["scopeState"] == "down"));
    let _silent = lab.connect("scope-timeout");
    expire(&lab, "scope-timeout", stale[0]["scopeId"].as_str());
    lab.count("all", 1);
    let other = lab.routes().remove(0);
    assert_eq!(other["routeId"], stale[1]["routeId"]);
    assert_eq!(other["scopeState"], "down");
    assert_eq!(other["staleReason"], "bmp-session-close");
}

#[test]
fn bmp_restart_page_restore() {
    let mut lab = Lab::new();
    let mut stream = lab.open();
    stream.write_all(&all_frames()).unwrap();
    finish_feed(&lab, &mut stream);
    let client = lab.client("demo-bmp-router");
    let before = lab.page(json!({"page":2,"pageSize":25}));
    assert_eq!(rows(&before["list"]).len(), 25);
    lab.reopen();
    let offline = lab.page(json!({"page":2,"pageSize":25,"routeState":"stale"}));
    assert_eq!(offline["total"], before["total"]);
    for (a, b) in rows(&before["list"]).iter().zip(rows(&offline["list"])) {
        assert_eq!(a["routeId"], b["routeId"]);
        assert_eq!(a["persistentScopeId"], b["persistentScopeId"]);
        assert_eq!(lab.detail(b), *b);
    }
    assert_eq!(lab.call("getClient", vec![client])["isOnline"], false);
    assert!(!lab.root.path().join("bmp/bmp.sqlite3").exists());
}

#[test]
fn bmp_route_aging_integration() {
    let lab = Lab::new();
    let mut s = lab.seed("aging", remote(), 4);
    send(&mut s, &[up(remote()), announce(remote(), 0, 2, 200)]);
    lab.count("active", 2);
    expire(&lab, "aging", None);
    lab.count("all", 2);
    let rows = lab.routes();
    assert_eq!(rows[0]["scopeStaleReason"], "refresh-timeout");
    assert_eq!(rows[0]["scopeState"], "ready");
    send(
        &mut s,
        &[up(remote()), announce(remote(), 0, 1, 250), eor(remote())],
    );
    lab.count("all", 1);
    let row = lab.routes().remove(0);
    assert_eq!(row["scopeState"], "ready");
    assert_eq!(row["currentEpoch"], row["eorEpoch"]);
    assert!(row["scopeStaleReason"].is_null());
}

#[test]
fn bmp_session_lifecycle() {
    let lab = Lab::new();
    let mut v3 = lab.open();
    let mut initiation = init("router-v3");
    initiation[0] = bmp::V3;
    v3.write_all(&initiation).unwrap();
    let mut v4 = lab.connect("router-v4");
    lab.online(2);
    assert_eq!(lab.client("router-v3")["bmpVersion"], 3);
    assert_eq!(lab.client("router-v4")["bmpVersion"], 4);
    let p = local(1);
    let families = [V4, Family::IPV6_UNICAST, frames::VPNV4, frames::VPNV6];
    send(
        &mut v4,
        &[
            frames::peer_up(&p, &families, None, Some("blue"), ROUTER_ID, 0).unwrap(),
            announce(p, 0, 2, 100),
        ],
    );
    lab.count("active", 2);
    let selector = lab.client("router-v4");
    for online in [true, false] {
        if !online {
            lab.app_shutdown();
        }
        let owners = lab.call("getBgpInstances", vec![selector.clone()]);
        assert_eq!(rows(&owners).len(), families.len());
        assert_eq!(
            rows(&owners)
                .iter()
                .filter(|o| o["routeSummary"]["total"] == 0)
                .count(),
            3
        );
        assert!(rows(&owners).iter().all(|o| o["isOnline"] == online));
    }
    lab.app_shutdown();
    assert_eq!(lab.events("bmp:termination").len(), 2);
}

#[test]
fn bmp_stale_purge_app_ui() {
    for p in [remote(), local(20)] {
        let lab = Lab::new();
        let s = lab.seed("stale", p, 4);
        let row = lab.routes().remove(0);
        drop(s);
        lab.online(0);
        let mut invalid = selector(&row);
        invalid[1]["scopeId"] = json!("stale-selection");
        let method = if p.peer_type == bmp::peer_type::LOC_RIB {
            "purgeStaleBgpInstanceRoutes"
        } else {
            "purgeStaleBgpRoutes"
        };
        assert!(lab.try_call(method, invalid).is_err());
        lab.count("stale", 4);
        assert_eq!(lab.purge(&row), 4);
        assert_eq!(lab.purge(&row), 0);
        lab.count("all", 0);
    }
}

#[test]
fn bmp_statistics_persistence() {
    let mut lab = Lab::new();
    let mut s = lab.connect("statistics-rpc-test");
    let p = peer(Ipv4Addr::new(198, 51, 100, 80), 65080, 0);
    let packet = bmp::encode::statistics(
        &p,
        &[bmp::encode::RibCount {
            kind: 0,
            family: None,
            value: 80,
        }],
    )
    .unwrap();
    s.write_all(&packet).unwrap();
    wait(|| lab.events("bmp:statisticsReport"), |v| !v.is_empty());
    let client = lab.client("statistics-rpc-test");
    let live = lab.call("getBgpStatisticsReports", vec![client.clone()]);
    assert_eq!(live[0]["statistics"][0]["type"], 0);
    assert_eq!(live[0]["statistics"][0]["value"], 80);
    assert_eq!(live[0]["session"]["sessionIp"], "198.51.100.80");
    assert_eq!(live[0]["session"]["sessionAs"], 65080);
    assert_eq!(live[0]["session"]["isOnline"], true);
    let stored = || {
        lab.db("statistics-rpc-test")
            .query_row("SELECT data FROM statistics WHERE rib=1", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap()
    };
    let snapshot = stored();
    let mut expected_row = live[0].clone();
    expected_row["client"] = json!({"connectionId":client["connectionId"]});
    assert_eq!(
        serde_json::from_str::<Value>(&snapshot).unwrap(),
        expected_row
    );
    lab.reopen();
    let restored = lab
        .db("statistics-rpc-test")
        .query_row("SELECT data FROM statistics WHERE rib=1", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap();
    assert_eq!(restored, snapshot);
    let persisted = lab.call("getBgpStatisticsReports", vec![client.clone()]);
    let mut expected = live;
    expected[0]["client"] = lab.clients()[0].clone();
    // As in bmp_statistics_worker.js, the raw snapshot survives unchanged
    // while an offline report's live session projection must be offline.
    expected[0]["session"]["isOnline"] = json!(false);
    assert_eq!(persisted, expected);
    assert_eq!(
        lab.call("getBgpInstanceStatisticsReports", vec![client]),
        json!([])
    );
}

#[test]
fn bmp_statistics_worker() {
    let lab = Lab::new();
    let mut s = lab.connect("reports");
    let stages = [
        (counters::PRE_IN, 10),
        (counters::POST_IN, 20),
        (counters::PRE_OUT, 30),
        (counters::POST_OUT, 40),
    ];
    send(
        &mut s,
        &[
            frames::statistics(&remote(), &[V4], &stages).unwrap(),
            frames::statistics(&local(1), &[V4], &[(counters::LOCAL, 20)]).unwrap(),
        ],
    );
    wait(|| lab.events("bmp:statisticsReport"), |v| v.len() == 5);
    drop(s);
    lab.online(0);
    let client = lab.client("reports");
    let db = Connection::open(lab.db_path("reports")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE; DELETE FROM statistics;")
        .unwrap();
    let offline = lab.call("getBgpInstanceStatisticsReports", vec![client.clone()]);
    assert_eq!(rows(&offline).len(), 1);
    assert_eq!(offline[0]["statistics"][0]["value"], 20);
    assert_eq!(offline[0]["client"]["isOnline"], false);
    assert_eq!(offline[0]["instance"]["isOnline"], false);
    let offline_peers = lab.call("getBgpStatisticsReports", vec![client.clone()]);
    assert_eq!(rows(&offline_peers).len(), 4);
    db.execute_batch("ROLLBACK").unwrap();
    let mut live = None;
    for first in [10, 11] {
        if first == 11 {
            let mut stream = lab.connect("reports");
            stream
                .write_all(
                    &frames::statistics(&remote(), &[V4], &[(counters::PRE_IN, 11)]).unwrap(),
                )
                .unwrap();
            wait(|| lab.events("bmp:statisticsReport"), |v| v.len() == 6);
            live = Some(stream);
        }
        let all = lab.call("getBgpStatisticsReports", vec![client.clone()]);
        assert_eq!(rows(&all).len(), 4);
        for (rib, n) in [(1, first), (2, 20), (4, 30), (5, 40)] {
            let row = rows(&all).iter().find(|r| r["ribType"] == rib).unwrap();
            assert_eq!(row["statistics"][0]["value"], n);
            assert_eq!(row["client"]["isOnline"], live.is_some());
            assert_eq!(row["session"]["isOnline"], live.is_some() && rib == 1);
            assert_eq!(
                row["client"]["connectionState"],
                if live.is_some() { "open" } else { "closed" }
            );
            if let Some(feed) = &live {
                assert_eq!(
                    row["client"]["remotePort"],
                    feed.local_addr().unwrap().port()
                );
            }
        }
    }
}
