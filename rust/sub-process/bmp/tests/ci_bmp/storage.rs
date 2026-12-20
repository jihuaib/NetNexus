use super::*;

#[test]
fn bmp_committed_route_refresh_sqlite() {
    let lab = Lab::new();
    let mut s = lab.seed("refresh", remote(), 3);
    let before = lab.routes();
    send(
        &mut s,
        &[
            announce(remote(), 0, 1, 200),
            withdraw(remote(), 1, 1),
            eor(remote()),
        ],
    );
    lab.count("active", 2);
    let after = lab.routes();
    assert_eq!(after[0]["routeId"], before[0]["routeId"]);
    assert_eq!(after[0]["localPref"], 200);
    assert_eq!(after[1]["routeKey"], before[2]["routeKey"]);
    assert_eq!(after[0]["scopeState"], "ready");
}

#[test]
fn bmp_client_database_isolation() {
    let mut lab = Lab::new();
    let a = lab.seed("first", remote(), 1);
    let b = lab.seed("second", remote(), 1);
    for (name, mut s) in [("first", &a), ("second", &b)] {
        s.write_all(&[history("evpn-announce"), history("flowspec-announce")].concat())
            .unwrap();
        let src = lab.client(name)["sourceId"].clone();
        wait(|| lab.page(json!({"sourceId":src})), |r| r["total"] == 3);
        let db = lab.db(name);
        assert_eq!(scalar(&db, "SELECT count(*) FROM clients"), 1);
        assert_eq!(scalar(&db, "SELECT count(*) FROM routes"), 3);
        let physical: String = db
            .query_row("SELECT src FROM identity", [], |r| r.get(0))
            .unwrap();
        assert_eq!(src, physical);
        consistent(&db);
    }
    let page = lab.page(json!({"pageSize":4}));
    assert_eq!(page["total"], 6);
    assert_eq!(page["hasMore"], true);
    assert_ne!(page["list"][2]["sourceId"], page["list"][3]["sourceId"]);
    let rest = lab.page(json!({"cursor":page["nextCursor"],"pageSize":4}));
    assert_eq!(rows(&rest["list"]).len(), 2);
    assert_eq!(rest["nextCursor"], Value::Null);
    lab.reopen();
    lab.call("deleteClientData", vec![lab.client("first")]);
    lab.count("all", 3);
    assert_eq!(lab.clients()[0]["sysName"], "second");
}

#[test]
fn bmp_client_persistence_store_edges() {
    let mut lab = Lab::new();
    let mut s = lab.seed("cursor", remote(), 7);
    let result = lab.page(json!({"pageSize":2}));
    let first = rows(&result["list"]);
    send(&mut s, &[withdraw(remote(), 1, 2)]);
    lab.count("active", 5);
    let second=lab.page(json!({"cursor":result["nextCursor"],"includeTotal":false,"pageSize":2,"scopeId":first[0]["scopeId"]}));
    assert!(second["total"].is_null());
    assert_eq!(second["list"][0]["ip"], "10.0.3.0");
    assert_eq!(second["hasMore"], true);
    for cursor in ["bad", "routes-v1:0", "routes-v1:-1", "routes-v1:foo"] {
        assert!(lab
            .try_call("getPersistedRoutes", vec![json!({"cursor":cursor})])
            .is_err());
    }
    lab.app_shutdown();
    let path = lab.db_path("cursor");
    let other = lab.files().join(format!("{}.sqlite3", "a".repeat(64)));
    std::fs::rename(&path, &other).unwrap();
    assert!(instance(&lab.root, Events::default()).is_err());
    std::fs::rename(other, &path).unwrap();
    lab.reopen();
    lab.count("stale", 5);
}

#[test]
fn bmp_committed_route_refresh() {
    let lab = Lab::new();
    let mut s = lab.connect("route");
    let p = remote();
    send(&mut s, &[announce(p, 0, 3, 100)]);
    let first = wait(|| lab.events("bmp:routeUpdate"), |v| !v.is_empty()).remove(0);
    assert_eq!(first["changedCount"], 3);
    assert_eq!(first["sourceId"], lab.client("route")["sourceId"]);
    assert_eq!(first["scopeId"], lab.routes()[0]["scopeId"]);
    assert_eq!(first["type"], 1);
    send(&mut s, &[withdraw(p, 1, 2)]);
    let next = wait(|| lab.events("bmp:routeUpdate"), |v| v.len() >= 2)
        .pop()
        .unwrap();
    assert_eq!(next["type"], 0);
    assert_eq!(next["changedCount"], 2);
    assert_eq!(lab.page(json!({}))["total"], 1);
    send(&mut s, &[up(p)]);
    let stale = wait(|| lab.events("bmp:routeUpdate"), |v| v.len() >= 3)
        .pop()
        .unwrap();
    assert_eq!(stale["type"], 2);
    assert_eq!(stale["scopeId"], first["scopeId"]);
    send(&mut s, &[eor(p)]);
    lab.count("all", 0);
}

#[test]
fn bmp_incremental_events() {
    let lab = Lab::new();
    let mut s = lab.connect("events");
    send(
        &mut s,
        &[announce(remote(), 0, 1, 100), announce(local(1), 0, 1, 100)],
    );
    lab.count("active", 2);
    let client = lab.client("events");
    for (event, owner, route) in [
        ("bmp:sessionUpdate", "session", "bmp:routeUpdate"),
        ("bmp:instanceUpdate", "instance", "bmp:instanceRouteUpdate"),
    ] {
        let first = wait(|| lab.events(event), |v| !v.is_empty()).remove(0);
        let update = wait(|| lab.events(route), |v| !v.is_empty()).remove(0);
        assert_eq!(first["sourceId"], client["sourceId"]);
        assert_eq!(update["sourceId"], client["sourceId"]);
        assert_eq!(update["changedCount"], 1);
        assert_eq!(first[owner]["persistentOwnerKey"], update["ownerKey"]);
        assert_eq!(update[owner]["persistentScopeId"], update["scopeId"]);
        assert!(update[owner].get("routeScopes").is_none());
    }
    drop(s);
    lab.online(0);
    for row in lab.routes() {
        assert_eq!(lab.purge(&row), 1);
    }
    for name in ["bmp:routeUpdate", "bmp:instanceRouteUpdate"] {
        let event = lab.events(name).pop().unwrap();
        assert_eq!(event["type"], 0);
        assert_eq!(event["changedCount"], 1);
    }
}

#[test]
fn bmp_ingest_attribute_reuse() {
    let lab = Lab::new();
    let mut s = lab.connect("attrs");
    let p = remote();
    let update = packet(0, 65, 100);
    let status = bmp::path_status::BEST.to_be_bytes();
    let marked = bmp::encode::route_monitoring(
        &p,
        &[
            (tlv::BGP_MESSAGE, 0, &update),
            (tlv::PATH_MARKING, 1, &status),
        ],
    )
    .unwrap();
    send(&mut s, &[up(p), marked]);
    lab.count("active", 65);
    let db = lab.db("attrs");
    assert_eq!(scalar(&db, "SELECT count(*) FROM attributes"), 1);
    assert_eq!(scalar(&db, "SELECT refs FROM attributes"), 65);
    assert_eq!(scalar(&db, "SELECT count(*) FROM annotations"), 2);
    let routes = lab.routes();
    assert_eq!(routes[0]["pathStatus"], bmp::path_status::BEST);
    assert!(routes[1]["pathStatus"].is_null());
    assert!(routes.iter().all(|r| r["nextHop"] == "192.0.2.1"));
    consistent(&db);
}

#[test]
fn bmp_ingest_compact_reuse() {
    let lab = Lab::new();
    let mut s = lab.seed("compact", remote(), 65);
    let db = lab.db("compact");
    let before = lab.routes();
    assert!(before
        .iter()
        .all(|r| r["ownerKey"] == before[0]["ownerKey"] && r["scopeId"] == before[0]["scopeId"]));
    send(
        &mut s,
        &[
            announce(remote(), 65, 65, 100),
            announce(local(1), 0, 65, 100),
        ],
    );
    lab.count("active", 195);
    for (table, n) in [
        ("clients", 1),
        ("scopes", 2),
        ("owners", 2),
        ("attributes", 1),
        ("annotations", 1),
    ] {
        assert_eq!(scalar(&db, &format!("SELECT count(*) FROM {table}")), n);
    }
    consistent(&db);
}

#[test]
fn bmp_ingest_dto_handoff() {
    let lab = Lab::new();
    let mut s = lab.connect("handoff");
    let p = remote();
    send(
        &mut s,
        &[
            up(p),
            announce(p, 0, 2, 100),
            withdraw(p, 0, 1),
            announce(p, 2, 1, 200),
        ],
    );
    wait(
        || lab.routes(),
        |routes| routes.len() == 2 && routes[1]["localPref"] == 200,
    );
    let rows = lab.routes();
    assert_eq!(rows[0]["ip"], "10.0.1.0");
    assert_eq!(rows[0]["localPref"], 100);
    assert_eq!(rows[1]["ip"], "10.0.2.0");
    assert_eq!(
        scalar(
            &lab.db("handoff"),
            "SELECT count(*) FROM routes WHERE typeof(nlri)='blob'"
        ),
        2
    );
}

fn history_frames(action: &str) -> Vec<Vec<u8>> {
    ["evpn", "bgp-ls", "flowspec"]
        .map(|kind| history(&format!("{kind}-{action}")))
        .into()
}

#[test]
fn bmp_non_ip_bulk_refresh() {
    let lab = Lab::new();
    let mut a = lab.connect("a");
    let mut b = lab.connect("b");
    let initial = history_frames("announce");
    send(&mut a, &initial);
    send(&mut b, &initial);
    lab.count("active", 6);
    let before = lab.routes();
    send(&mut a, &history_frames("replace"));
    wait(
        || lab.routes(),
        |v| {
            v.iter()
                .filter(|r| r["localPref"].as_u64().unwrap() > 200)
                .count()
                == 3
        },
    );
    for (r, old) in lab.routes().iter().zip(before.iter()) {
        assert_eq!(r["routeKey"], old["routeKey"]);
        assert_eq!(r["routeId"], old["routeId"]);
    }
    send(&mut a, &history_frames("withdraw"));
    lab.count("active", 3);
    let b_id = lab.client("b")["sourceId"].clone();
    assert!(lab.routes().iter().all(|r| r["sourceId"] == b_id));
    consistent(&lab.db("a"));
    consistent(&lab.db("b"));
}

#[test]
fn bmp_persistence_bulk_refresh() {
    let lab = Lab::new();
    let p = remote();
    let mut s = lab.seed("bulk", p, 750);
    let before = lab.routes();
    send(
        &mut s,
        &[
            announce(p, 0, 750, 100),
            announce(p, 250, 250, 200),
            withdraw(p, 500, 250),
        ],
    );
    lab.count("active", 500);
    for (i, r) in lab.routes().iter().enumerate() {
        assert_eq!(r["routeId"], before[i]["routeId"]);
        assert_eq!(r["localPref"], if i < 250 { 100 } else { 200 });
        assert!(r["lastSeenAt"].as_str() > before[i]["lastSeenAt"].as_str());
    }
    let db = lab.db("bulk");
    assert_eq!(
        scalar(&db, "SELECT count(*) FROM attributes WHERE refs=250"),
        2
    );
    consistent(&db);
}

#[test]
fn bmp_persistence_current_refs() {
    let lab = Lab::new();
    let p = remote();
    let mut s = lab.seed("refs", p, 8);
    let db = lab.db("refs");
    send(&mut s, &[up(p), announce(p, 0, 3, 200)]);
    lab.count("stale", 5);
    assert_eq!(scalar(&db, "SELECT remaining FROM history"), 5);
    consistent(&db);
    send(&mut s, &[withdraw(p, 3, 2), announce(p, 5, 1, 200), eor(p)]);
    lab.count("all", 4);
    assert_eq!(scalar(&db, "SELECT count(*) FROM history"), 0);
    assert_eq!(scalar(&db, "SELECT refs FROM attributes"), 4);
    consistent(&db);
}

#[test]
fn bmp_persistence_descriptor_reuse() {
    let lab = Lab::new();
    let mut s = lab.connect("descriptors");
    for p in [remote(), local(1)] {
        send(
            &mut s,
            &[
                up(p),
                announce(p, 0, 32, 100),
                announce(p, 32, 32, 100),
                eor(p),
            ],
        );
    }
    lab.count("active", 128);
    let db = lab.db("descriptors");
    assert_eq!(scalar(&db, "SELECT count(DISTINCT attr) FROM routes"), 1);
    assert_eq!(scalar(&db, "SELECT count(DISTINCT meta) FROM routes"), 1);
    for i in 0..2 {
        let group = lab.page(json!({"scopeKind":if i==0{"peer"}else{"loc-rib"}}));
        assert_eq!(group["total"], 64);
        assert!(rows(&group["list"])
            .iter()
            .all(|r| r["scopeId"] == group["list"][0]["scopeId"]));
    }
    consistent(&db);
}

#[test]
fn bmp_persistence_existing_objects() {
    let mut lab = Lab::new();
    let p = remote();
    let s = lab.seed("existing", p, 501);
    let ids = lab
        .routes()
        .into_iter()
        .map(|r| r["routeId"].clone())
        .collect::<Vec<_>>();
    drop(s);
    lab.reopen();
    lab.start(json!({"threadCount":1}));
    let mut s = lab.seed("existing", p, 501);
    send(&mut s, &[announce(p, 501, 1, 100)]);
    lab.count("active", 502);
    let db = lab.db("existing");
    assert_eq!(scalar(&db, "SELECT count(*) FROM attributes"), 1);
    assert_eq!(scalar(&db, "SELECT refs FROM attributes"), 502);
    for (route, id) in lab.routes().iter().zip(ids) {
        assert_eq!(route["routeId"], id);
    }
    consistent(&db);
}

#[test]
fn bmp_persistence_mutation() {
    let lab = Lab::new();
    let mut s = lab.seed("m", remote(), 1);
    let row = lab.routes().remove(0);
    assert_eq!(row["routeKey"], "0|0:0|10.0.0.0|24");
    assert_eq!(row["communities"], "65000:100");
    assert_eq!(row["asPath"], "65000 65001");
    assert_eq!(row["nextHop"], "192.0.2.1");
    assert_eq!(lab.detail(&row), row);
    send(&mut s, &[withdraw(remote(), 0, 1)]);
    lab.count("all", 0);
    assert!(lab.detail(&row).is_null());
    consistent(&lab.db("m"));
}

#[test]
fn bmp_persistence_partitions() {
    let lab = Lab::new();
    let mut s = lab.connect("mixed");
    let p = remote();
    send(
        &mut s,
        &[up(p), announce(p, 0, 1, 100), announce(local(1), 0, 1, 100)],
    );
    send(&mut s, &history_frames("announce"));
    lab.count("active", 5);
    let db = lab.db("mixed");
    assert_eq!(scalar(&db, "SELECT count(*) FROM scopes"), 5);
    assert_eq!(scalar(&db, "SELECT count(DISTINCT key) FROM routes"), 4);
    assert_eq!(scalar(&db, "SELECT count(*) FROM attributes"), 4);
    consistent(&db);
    send(&mut s, &history_frames("withdraw"));
    send(&mut s, &[withdraw(p, 0, 1)]);
    lab.count("all", 1);
    assert_eq!(lab.routes()[0]["scopeKind"], "loc-rib");
    consistent(&db);
}

#[test]
fn bmp_persistence_query_statistics() {
    let lab = Lab::new();
    let mut s = lab.seed("query", remote(), 500);
    let mut messages = Vec::new();
    for i in 0..100 {
        messages.push(announce(remote(), 500 + i, 1, 200 + i as u32));
    }
    send(&mut s, &messages);
    lab.count("active", 600);
    let db = lab.db("query");
    assert_eq!(scalar(&db, "SELECT count(*) FROM attributes"), 101);
    let plan: String = db
        .query_row(
            "EXPLAIN QUERY PLAN SELECT attr FROM routes WHERE attr=?",
            [1],
            |r| r.get(3),
        )
        .unwrap();
    assert!(plan.contains("routes_attr"), "{plan}");
    let page = lab.page(json!({"page":24,"pageSize":25}));
    assert_eq!(page["total"], 600);
    assert_eq!(page["list"][24]["localPref"], 299);
    assert_eq!(page["hasMore"], false);
}

#[test]
fn bmp_persistence_refresh() {
    let lab = Lab::new();
    let mut s = lab.seed("replay", remote(), 2);
    let db = lab.db("replay");
    let before = lab.routes();
    let attr = scalar(&db, "SELECT attr FROM routes LIMIT 1");
    send(&mut s, &[announce(remote(), 0, 2, 100), eor(remote())]);
    let after = wait(|| lab.routes(), |r| r[1]["scopeState"] == "ready");
    for (r, old) in after.iter().zip(before) {
        assert_eq!(r["routeId"], old["routeId"]);
        assert_eq!(r["routeKey"], old["routeKey"]);
        assert!(r["lastSeenAt"].as_str() > old["lastSeenAt"].as_str());
    }
    assert_eq!(scalar(&db, "SELECT attr FROM routes LIMIT 1"), attr);
    send(&mut s, &[announce(remote(), 0, 1, 500)]);
    wait(|| lab.routes(), |r| r[0]["localPref"] == 500);
    assert_eq!(scalar(&db, "SELECT count(*) FROM attributes"), 2);
    consistent(&db);
}

#[test]
fn bmp_persistence_storage_regressions() {
    let lab = Lab::new();
    let mut s = lab.seed("storage", remote(), 4);
    let db = lab.db("storage");
    let marked = Report {
        marking: Some(bmp::path_status::PRIMARY),
        ..Default::default()
    }
    .encode(&remote(), &packet(0, 2, 200))
    .unwrap();
    send(&mut s, &[marked.clone(), marked, withdraw(remote(), 3, 1)]);
    lab.count("all", 3);
    assert_eq!(scalar(&db, "SELECT count(*) FROM attributes"), 2);
    assert_eq!(scalar(&db, "SELECT count(*) FROM annotations"), 2);
    consistent(&db);
    send(&mut s, &[announce(remote(), 0, 2, 100)]);
    wait(
        || scalar(&db, "SELECT count(*) FROM annotations"),
        |v| *v == 1,
    );
    assert_eq!(scalar(&db, "SELECT refs FROM attributes"), 3);
    consistent(&db);
    assert_eq!(
        lab.page(json!({"prefixExact":"10.0.0.0","rd":"65000:3"}))["total"],
        0
    );
}

#[test]
fn bmp_persistence_store() {
    let mut lab = Lab::new();
    let mut s = lab.seed("store", remote(), 31);
    assert_eq!(lab.status()["journalMode"], "wal");
    for (filter, total) in [
        (json!({"afi":1,"safi":1,"ribType":1}), 31),
        (json!({"prefix":"10.0.1"}), 11),
        (json!({"prefixExact":"10.0.1.0","prefixLength":24}), 1),
        (json!({"prefixFilter":"10.0.2.254/24"}), 1),
        (json!({"prefixCidrs":["10.0.0.0/24","10.0.1.0/24"]}), 2),
        (json!({"scopeKind":"loc-rib"}), 0),
        (json!({"routeState":"stale"}), 0),
    ] {
        assert_eq!(lab.page(filter.clone())["total"], total, "{filter}");
    }
    let page = lab.page(json!({"page":2,"pageSize":25}));
    assert_eq!(rows(&page["list"]).len(), 6);
    assert_eq!(page["list"][0]["ip"], "10.0.25.0");
    send(
        &mut s,
        &[withdraw(remote(), 0, 5), announce(remote(), 5, 5, 250)],
    );
    lab.count("active", 26);
    lab.reopen();
    lab.count("stale", 26);
    consistent(&lab.db("store"));
    assert!(
        lab.call("deletePersistenceDatabase", vec![])["deleted"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(lab.status()["ready"], false);
}

#[test]
fn bmp_persistence_withdraw_identity() {
    let lab = Lab::new();
    let mut s = lab.connect("withdraw");
    for kind in ["evpn", "bgp-ls", "flowspec"] {
        let a = history(&format!("{kind}-announce"));
        let w = history(&format!("{kind}-withdraw"));
        send(&mut s, &[a]);
        lab.count("active", 1);
        let row = lab.routes().remove(0);
        assert!(row["rawNlri"].is_string());
        assert_eq!(lab.detail(&row), row);
        send(&mut s, &[w]);
        lab.count("all", 0);
        assert!(lab.detail(&row).is_null());
        consistent(&lab.db("withdraw"));
    }
}
