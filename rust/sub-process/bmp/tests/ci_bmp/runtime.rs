use super::*;
use netnexus_bmp::database_files;
use std::fs;

fn closed(mut s: TcpStream) {
    match s.read(&mut [0; 1]) {
        Ok(0) => (),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ) => {}
        other => panic!("socket still open: {other:?}"),
    }
}

#[test]
fn bmp_thread_count_config() {
    let mut lab = Lab::stopped();
    assert_eq!(lab.call("loadBmpConfig", vec![])["threadCount"], 4);
    for (input, n) in [
        (json!(1), 1),
        (json!(4), 4),
        (json!(16), 16),
        (json!("1"), 1),
    ] {
        let saved = lab.call(
            "saveBmpConfig",
            vec![json!({"threadCount":input,"untrusted":"not-config"})],
        );
        assert_eq!(saved["threadCount"], n);
        assert_eq!(BmpSettings::new(lab.root.path()).unwrap().get(), saved);
        assert!(saved.get("untrusted").is_none());
    }
    let path = lab.root.path().join("bmp/config.json");
    let last = fs::read(&path).unwrap();
    for invalid in rows(&json!([-1, 0, 17, "", true, 1.5, "1.5", [], {}])) {
        for method in ["saveBmpConfig", "startBmp"] {
            assert!(lab
                .try_call(method, vec![json!({"threadCount":invalid})])
                .is_err());
            assert_eq!(fs::read(&path).unwrap(), last);
            assert_eq!(lab.status()["running"], false);
        }
    }
    for n in [3, 16] {
        lab.start(json!({"threadCount":n}));
        let status = lab.status();
        assert_eq!(status["writerWorkerCount"], n);
        assert_eq!(status["ingestWorkerCount"], n);
        lab.app_shutdown();
    }
    fs::write(&path, br#"{"threadCount":17}"#).unwrap();
    assert!(BmpSettings::new(lab.root.path()).is_err());
    assert_eq!(fs::read(&path).unwrap(), br#"{"threadCount":17}"#);
}

#[test]
fn bmp_source_instance_config() {
    let mut lab = Lab::stopped();
    let default = lab.call("loadBmpConfig", vec![]);
    assert_eq!(default["sourceInstanceTemplate"], "h3c");
    assert_eq!(default["sourceInstanceTlvType"], 0);
    assert_eq!(
        default["sourceInstanceCustomTemplate"],
        "bgp instance name:{instance}"
    );
    let custom = json!({"sourceInstanceTemplate":"custom","sourceInstanceTlvType":"32768",
        "sourceInstanceCustomTemplate":"BGP [instance] = {instance} (active)"});
    for input in [
        json!({"sourceInstanceTemplate":"fullValue","sourceInstanceTlvType":65535}),
        custom.clone(),
    ] {
        let saved = lab.call("saveBmpConfig", vec![input]);
        assert_eq!(BmpSettings::new(lab.root.path()).unwrap().get(), saved);
    }
    let saved = lab.call("loadBmpConfig", vec![]);
    for invalid in rows(&json!([null, -1, 65536, 1.5, "", " ", "1.5", true, [], {}])) {
        assert!(lab
            .try_call(
                "saveBmpConfig",
                vec![json!({"sourceInstanceTlvType":invalid})]
            )
            .is_err());
    }
    for template in ["", "missing", "{instance}{instance}", "{instance}\n"] {
        let invalid =
            json!({"sourceInstanceTemplate":"custom","sourceInstanceCustomTemplate":template});
        assert!(lab.try_call("startBmp", vec![invalid.clone()]).is_err());
        assert!(lab.try_call("saveBmpConfig", vec![invalid]).is_err());
    }
    assert_eq!(lab.call("loadBmpConfig", vec![]), saved);
    lab.start(custom);
    let mut s = lab.open();
    let text = b"BGP [instance] = vpn-blue (active)";
    let mut frame = vec![
        bmp::V3,
        0,
        0,
        0,
        (14 + text.len()) as u8,
        bmp::message::INITIATION,
    ];
    frame.extend(bmp::ENTERPRISE_FLAG.to_be_bytes());
    frame.extend((4 + text.len() as u16).to_be_bytes());
    frame.extend(25506_u32.to_be_bytes());
    frame.extend(text);
    s.write_all(&frame).unwrap();
    lab.online(1);
    assert_eq!(lab.clients()[0]["bgpInstanceName"], "vpn-blue");
}

#[test]
fn bmp_bgp_instance_identity() {
    // Original H3C 205-byte capture from bmp_bgp_instance_identity.js.
    let capture = hex::decode(concat!(
        "03000000cd040001009f48334320436f6d7761726520506c6174666f726d20536f6674776172652c20",
        "536f6674776172652056657273696f6e20392e312e3035382c20416c70686120373137302020483343",
        "2053696d7761726536342020436f707972696768742028632920323030342d32303236204e65772048",
        "334320546563686e6f6c6f6769657320436f2e2c204c74642e20416c6c2072696768747320726573",
        "65727665642e000200034833430000001962677020696e7374616e6365206e616d653a64656661756c74"
    ))
    .unwrap();
    assert_eq!(bmp::frame_length(&capture).unwrap(), 205);
    let mut lab = Lab::new();
    let mut a = lab.open();
    a.write_all(&capture).unwrap();
    lab.online(1);
    let first = lab.client("H3C");
    assert_eq!(first["bgpInstanceName"], "default");
    assert!(first["sysDesc"]
        .as_str()
        .unwrap()
        .starts_with("H3C Comware Platform Software"));
    let mut second = capture[..capture.len() - 7].to_vec();
    *second.get_mut(4).unwrap() -= 2;
    let size = second.len() - b"bgp instance name:".len() - 1;
    second[size] -= 2;
    second.extend(b"test1");
    let mut b = lab.open();
    b.write_all(&second).unwrap();
    lab.online(2);
    let clients = lab.clients();
    let other = rows(&clients)
        .iter()
        .find(|c| c["bgpInstanceName"] == "test1")
        .unwrap();
    assert_ne!(first["sourceId"], other["sourceId"]);
    assert_eq!(other["sysName"], "H3C");
    lab.reopen();
    assert_eq!(rows(&lab.clients()).len(), 2);
    lab.online(0);
    assert_eq!(
        lab.call("getClient", vec![other.clone()])["bgpInstanceName"],
        "test1"
    );
}

#[test]
fn bmp_tcp_ao_app() {
    let lab = Lab::stopped();
    let config = json!({"authType":"tcp-ao","tcpAoProfileIds":["profile-a"],"profiles":[{"key":"renderer-injected-secret"}],
        "tcpMd5ProfileIds":["inactive"],"keys":[{"keyEncrypted":"renderer-injected-ciphertext"}],"key":"renderer-injected-runtime-key"});
    let saved = lab.call("saveBmpConfig", vec![config]);
    assert_eq!(saved["tcpAoProfileIds"], json!(["profile-a"]));
    assert_eq!(saved["tcpMd5ProfileIds"], json!([]));
    assert!(!saved.to_string().contains("renderer-injected"));
    assert_eq!(BmpSettings::new(lab.root.path()).unwrap().get(), saved);
    for ids in [
        json!([]),
        json!([""]),
        json!(["a", "a"]),
        json!(vec!["p"; 33]),
    ] {
        assert!(lab
            .try_call(
                "saveBmpConfig",
                vec![json!({"authType":"tcp-ao","tcpAoProfileIds":ids})]
            )
            .is_err());
    }
    assert!(lab.try_call("startBmp", vec![saved]).is_err());
    assert_eq!(lab.status()["running"], false);
}

#[test]
fn bmp_tcp_auth_forward() {
    let lab = Lab::stopped();
    let reserved = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = reserved.local_addr().unwrap();
    drop(reserved);
    for kind in ["tcp-ao", "tcp-md5"] {
        let config = json!({"port":addr.port(),"authType":kind,"tcpAoProfileIds":["peer"],"tcpMd5ProfileIds":["peer"]});
        for auth in [
            json!({"authType":"none"}),
            json!({"authType":kind,"profiles":[]}),
        ] {
            assert!(lab
                .rt
                .block_on(lab.app.start_authenticated(config.clone(), auth))
                .is_err());
            assert!(!lab.rt.block_on(lab.app.running()));
            assert!(TcpStream::connect(addr).is_err());
        }
    }
    assert!(lab.events("bmp:runtimeChanged").is_empty());
}

#[test]
fn bmp_database_delete_app() {
    let mut lab = Lab::stopped();
    let path = lab.files();
    fs::create_dir_all(&path).unwrap();
    let legacy = lab.root.path().join("bmp/bmp.sqlite3");
    fs::write(&legacy, "legacy-only").unwrap();
    assert_eq!(
        database_files(lab.root.path(), false).unwrap()["exists"],
        false
    );
    let base = format!("{}.sqlite3", "a".repeat(64));
    for suffix in ["", "-shm", "-wal", "-journal"] {
        fs::write(path.join(format!("{base}{suffix}")), b"test").unwrap();
    }
    fs::write(path.join("next-ordinal"), "1").unwrap();
    fs::write(path.join("foreign.sqlite3"), "keep").unwrap();
    let info = database_files(lab.root.path(), false).unwrap();
    assert_eq!(info["fileCount"], 4);
    assert_eq!(info["totalSize"], 16);
    assert_eq!(info["clientDatabaseCount"], 1);
    assert_eq!(database_files(lab.root.path(), true).unwrap()["deleted"], 4);
    assert!(!path.join("next-ordinal").exists());
    assert_eq!(fs::read_to_string(&legacy).unwrap(), "legacy-only");
    assert_eq!(
        fs::read_to_string(path.join("foreign.sqlite3")).unwrap(),
        "keep"
    );
    assert_eq!(database_files(lab.root.path(), true).unwrap()["deleted"], 0);
    lab.start(json!({"threadCount":1}));
    assert!(lab.try_call("deletePersistenceDatabase", vec![]).is_err());
}

#[test]
fn bmp_database_version_check() {
    let lab = Lab::stopped();
    assert!(!lab.files().exists());
    assert_eq!(
        database_files(lab.root.path(), false).unwrap()["exists"],
        false
    );
    assert!(!lab.files().exists());
    fs::create_dir_all(lab.files()).unwrap();
    let file = lab.files().join(format!("{}.sqlite3", "b".repeat(64)));
    fs::write(&file, "corrupt database must be preserved").unwrap();
    assert!(instance(&lab.root, Events::default()).is_err());
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "corrupt database must be preserved"
    );
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    assert!(database_files(lab.root.path(), true).is_err());
    assert!(file.is_dir());
}

#[test]
fn bmp_database_version_startup() {
    let lab = Lab::stopped();
    fs::create_dir_all(lab.files()).unwrap();
    let db = Connection::open(lab.files().join(format!("{}.sqlite3", "a".repeat(64)))).unwrap();
    db.execute_batch("CREATE TABLE legacy(id INTEGER); PRAGMA user_version=123;")
        .unwrap();
    let events = Events::default();
    assert!(instance(&lab.root, events.clone()).is_err());
    assert!(events.lock().unwrap().is_empty());
    assert_eq!(scalar(&db, "PRAGMA user_version"), 123);
    assert_eq!(
        scalar(
            &db,
            "SELECT count(*) FROM sqlite_master WHERE name='legacy'"
        ),
        1
    );
}

#[test]
fn bmp_client_delete_app() {
    let lab = Lab::new();
    let a = lab.seed("a", remote(), 2);
    let _b = lab.seed("b", remote(), 3);
    let ca = lab.client("a");
    let path = lab.db_path("a");
    for key in ["connectionKey", "clientKey"] {
        assert_eq!(lab.call("getClient", vec![ca[key].clone()]), ca);
    }
    assert!(lab.try_call("deleteClientData", vec![ca.clone()]).is_err());
    drop(a);
    lab.online(1);
    let mut forged = ca.clone();
    forged["remoteIp"] = json!("192.0.2.10");
    assert!(lab.try_call("deleteClientData", vec![forged]).is_err());
    assert!(path.is_file());
    assert_eq!(
        lab.call("deleteClientData", vec![ca.clone()]),
        json!({"deleted":1,"sourceId":ca["sourceId"]})
    );
    assert!(!path.exists());
    assert_eq!(lab.status()["clientDatabaseCount"], 1);
    lab.count("active", 3);
    assert!(lab.events("bmp:routeLensInvalidated").len() >= 2);
}

#[test]
fn bmp_destructive_ipc_authorization() {
    // The Rust service additionally checks the caller's session scope upstream.
    // Here verify the collector cannot mutate an unrelated source via a forged owner.
    let lab = Lab::new();
    let a = lab.seed("a", remote(), 1);
    let _b = lab.seed("b", remote(), 1);
    drop(a);
    lab.online(1);
    let r = lab.page(json!({"routeState":"stale"}))["list"][0].clone();
    let mut forged = selector(&r);
    forged[0] = lab.client("b");
    assert!(lab.try_call("purgeStaleBgpRoutes", forged).is_err());
    assert!(lab
        .try_call("deleteClientData", vec![json!({"sourceId":r["sourceId"]})])
        .is_err());
    assert!(lab.try_call("deletePersistenceDatabase", vec![]).is_err());
    lab.count("stale", 1);
    assert_eq!(lab.purge(&r), 1);
    lab.count("active", 1);
}

#[test]
fn bmp_runtime_failure() {
    let lab = Lab::stopped();
    let reserved = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    let port = reserved.local_addr().unwrap().port();
    let args = vec![json!({"port":port,"threadCount":1})];
    assert!(lab.try_call("startBmp", args.clone()).is_err());
    assert!(!lab.rt.block_on(lab.app.running()));
    assert!(lab.events("bmp:runtimeChanged").is_empty());
    drop(reserved);
    lab.call("startBmp", args.clone());
    assert!(lab.try_call("startBmp", args).is_err());
    lab.app_shutdown();
    assert_eq!(
        lab.events("bmp:runtimeChanged"),
        [json!({"running":true}), json!({"running":false})]
    );
    assert!(TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok());
}

#[test]
fn bmp_duplicate_source() {
    for anonymous in [false, true] {
        let lab = Lab::new();
        let mut owner = lab.open();
        let mut frames = vec![up(remote()), announce(remote(), 0, 1, 100)];
        if !anonymous {
            frames.insert(0, init("owner"));
        }
        send(&mut owner, &frames);
        lab.count("active", 1);
        let first = lab.clients()[0].clone();
        let mut duplicate = lab.open();
        send(&mut duplicate, &frames);
        closed(duplicate);
        assert_eq!(lab.clients(), json!([first]));
        assert_eq!(lab.events("bmp:initiation").len(), 1);
        send(&mut owner, &[announce(remote(), 1, 1, 200)]);
        lab.count("active", 2);
        assert_eq!(lab.routes()[1]["localPref"], 200);
    }
}

#[test]
fn bmp_ingest_threads() {
    let lab = Lab::new();
    let _a = lab.seed("a", remote(), 1);
    let _b = lab.seed("b", remote(), 2);
    let status = lab.status();
    assert_eq!(status["ingestWorkerCount"], 2);
    assert_eq!(status["writerWorkerCount"], 2);
    assert_eq!(status["acceptingClients"], false);
    for key in [
        "threadId",
        "writerThreadId",
        "persistentSourceId",
        "persistentConnectionId",
    ] {
        assert_ne!(
            status["clientThreads"][0][key],
            status["clientThreads"][1][key]
        );
    }
    closed(lab.open());
    lab.app_shutdown();
    assert_eq!(lab.status()["activeClientCount"], 0);
    lab.count("stale", 3);
}

#[test]
fn bmp_ingest_resource_limits() {
    let lab = Lab::new();
    let mut a = lab.seed("healthy", remote(), 1);
    let mut b = lab.open();
    let mut frame = up(remote());
    b.write_all(&frame[..12]).unwrap();
    let st = wait(
        || lab.status(),
        |v| v["retainedBufferBytes"].as_u64().unwrap_or_default() > 0,
    );
    assert!(st["retainedBufferBytes"].as_u64() < st["retainedBufferLimitBytes"].as_u64());
    drop(b);
    wait(|| lab.status(), |v| v["activeClientCount"] == 1);
    let mut large = lab.open();
    frame[1..5].copy_from_slice(&((1024 * 1024 + 1) as u32).to_be_bytes());
    large.write_all(&frame[..bmp::HEADER_LEN]).unwrap();
    closed(large);
    send(&mut a, &[announce(remote(), 1, 1, 100)]);
    lab.count("active", 2);
    assert_eq!(lab.status()["watermark"]["failed"], false);
}

#[test]
fn bmp_ingest_pool_failure() {
    let mut lab = Lab::new();
    let mut malformed = lab.open();
    malformed
        .write_all(&[0, 0, 0, 0, 6, bmp::message::INITIATION])
        .unwrap();
    closed(malformed);
    let _ok = lab.seed("healthy", remote(), 1);
    lab.app_shutdown();
    let status = lab.status();
    for k in [
        "writerWorkerCount",
        "ingestWorkerCount",
        "activeClientCount",
    ] {
        assert_eq!(status[k], 0);
    }
    assert_eq!(status["clientThreads"], json!([]));
    lab.start(json!({"threadCount":1}));
    assert_eq!(lab.status()["ready"], true);
    assert_eq!(lab.status()["invalidFrames"], 0);
    assert_eq!(lab.status()["ingestWorkerCount"], 1);
}

#[test]
fn bmp_ingest_delete_fence() {
    let lab = Lab::new();
    let mut s = lab.seed("pending", remote(), 1);
    let client = lab.client("pending");
    assert!(lab
        .try_call("deleteClientData", vec![client.clone()])
        .is_err());
    send(&mut s, &[announce(remote(), 1, 600, 100), eor(remote())]);
    drop(s);
    lab.online(0);
    lab.count("stale", 601);
    wait(|| lab.status(), |v| v["activeClientCount"] == 0);
    assert_eq!(lab.call("deleteClientData", vec![client])["deleted"], 1);
    lab.count("all", 0);
    assert_eq!(lab.clients(), json!([]));
}

#[test]
fn bmp_client_persistence_pool() {
    let mut lab = Lab::stopped();
    lab.start(json!({}));
    assert_eq!(lab.status()["writerWorkerCount"], 4);
    // These names map to distinct writers under the stable source hash.
    let sockets = [6, 0, 5, 1]
        .into_iter()
        .map(|i| lab.seed(&format!("peer-{i}"), remote(), 1))
        .collect::<Vec<_>>();
    let threads = lab.status()["clientThreads"].clone();
    let mut ids = rows(&threads)
        .iter()
        .map(|v| v["writerThreadId"].as_u64().unwrap())
        .collect::<Vec<_>>();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 4);
    drop(sockets);
    lab.online(0);
    for _ in 0..2 {
        lab.app_shutdown();
    }
    assert_eq!(lab.status()["writerWorkerCount"], 0);
    lab.count("stale", 4);
}

#[test]
fn bmp_persistence_client() {
    let mut lab = Lab::new();
    assert_eq!(lab.status()["journalMode"], "wal");
    let mut feed = lab.seed("test", remote(), 2);
    assert_eq!(lab.status()["clientDatabaseCount"], 1);
    send(&mut feed, &[withdraw(remote(), 0, 1)]);
    lab.count("active", 1);
    let id = lab.routes()[0]["routeId"].clone();
    lab.reopen();
    assert_eq!(lab.status()["ready"], true);
    assert_eq!(lab.status()["writerWorkerCount"], 0);
    let restored = lab.page(json!({"routeId":id}));
    assert_eq!(restored["total"], 1);
    assert_eq!(restored["list"][0]["routeState"], "stale");
    assert!(lab
        .try_call("getPersistedRoutes", vec![json!({"routeState":"invalid"})])
        .is_err());
}

#[test]
fn bmp_persistence_open_owned_status() {
    let mut lab = Lab::new();
    let _a = lab.connect("router-1");
    let _b = lab.connect("router-2");
    lab.reopen();
    assert_eq!(lab.status()["clientDatabaseCount"], 2);
    assert_eq!(
        lab.call("getPersistenceDatabaseInfo", vec![])["clientDatabaseCount"],
        2
    );
    lab.call("deletePersistenceDatabase", vec![]);
    lab.reopen();
    assert_eq!(lab.status()["clientDatabaseCount"], 0);
    assert_eq!(lab.page(json!({"pageSize":2}))["list"], json!([]));
    assert_eq!(fs::read_dir(lab.files()).unwrap().count(), 0);
}

#[test]
fn bmp_persistence_node_fork() {
    let lab = Lab::new();
    let mut stream = lab.seed("feed", remote(), 1);
    let first = lab.page(json!({"routeState":"active"}));
    assert_eq!(first["total"], 1);
    drop(stream);
    lab.online(0);
    stream = lab.seed("feed", remote(), 1);
    send(&mut stream, &[announce(remote(), 1, 2, 100), eor(remote())]);
    lab.count("active", 3);
    let routes = lab.page(json!({"routeState":"active"}));
    let keys = rows(&routes["list"])
        .iter()
        .map(|r| &r["routeKey"])
        .collect::<Vec<_>>();
    assert_eq!(
        keys,
        [
            "0|0:0|10.0.0.0|24",
            "0|0:0|10.0.1.0|24",
            "0|0:0|10.0.2.0|24"
        ]
    );
    lab.app_shutdown();
    assert_eq!(lab.status()["writerWorkerCount"], 0);
}

#[test]
fn bmp_interactive_read_no_fence() {
    let lab = Lab::new();
    let _stream = lab.seed("test", remote(), 1);
    let db = Connection::open(lab.db_path("test")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE; UPDATE routes SET seen=0;")
        .unwrap();
    let topology = lab.call("getBgpSessions", vec![lab.client("test")]);
    assert_eq!(topology[0]["routeSummary"]["active"], 1);
    let r = lab.routes().remove(0);
    assert!(!r["lastSeenAt"].as_str().unwrap().starts_with("1970"));
    assert_eq!(lab.detail(&r), r);
    assert_eq!(
        lab.call("getRouteLens", vec![r["displayPrefix"].clone()])["summary"]["total"],
        1
    );
    db.execute_batch("ROLLBACK").unwrap();
}

#[test]
fn bmp_source_scoped_fence() {
    let lab = Lab::new();
    let _a = lab.seed("a", remote(), 1);
    let b = lab.seed("b", remote(), 2);
    drop(b);
    lab.online(1);
    let row = lab.page(json!({"routeState":"stale"}))["list"][0].clone();
    let db = Connection::open(lab.db_path("a")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert_eq!(lab.purge(&row), 2);
    lab.count("active", 1);
    assert!(lab
        .try_call(
            "purgeStaleBgpRoutes",
            vec![json!({"sourceId":"invalid-client"})]
        )
        .is_err());
    db.execute_batch("ROLLBACK").unwrap();
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);
impl Write for Log {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Log {
    fn run(&self, level: tracing::Level, body: impl FnOnce()) {
        let writer = self.clone();
        let logger = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_max_level(level)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(logger, body)
    }
    fn output(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

#[test]
fn bmp_sql_trace() {
    let db = Connection::open_in_memory().unwrap();
    let log = Log::default();
    let mut select = db.prepare("  SELECT\n    ?\tAS value  ").unwrap();
    let secret = "x".repeat(1024);
    log.run(tracing::Level::DEBUG, || {
        assert!(sql_trace::configure(&db));
        assert_eq!(
            select
                .query_row([&secret], |r| r.get::<_, String>(0))
                .unwrap(),
            secret
        );
        db.execute_batch(&format!("SELECT 1 /*{}*/", "字".repeat(1280)))
            .unwrap();
    });
    let output = log.output();
    assert!(output.contains("sql=SELECT ? AS value"), "{output}");
    assert!(output.contains("rows=1"));
    assert!(!output.contains(&"x".repeat(100)));
    assert_eq!(
        output
            .lines()
            .last()
            .unwrap()
            .split("sql=")
            .nth(1)
            .unwrap()
            .chars()
            .count(),
        1200
    );
    assert!(output.trim_end().ends_with('…'));
    log.run(tracing::Level::INFO, || assert!(!sql_trace::configure(&db)));
    log.run(tracing::Level::DEBUG, || {
        select.query_row([&secret], |_| Ok(())).unwrap();
    });
    assert_eq!(log.output(), output);
}

#[test]
fn bmp_sql_trace_routing() {
    let db = Connection::open_in_memory().unwrap();
    let logger = Log::default();
    logger.run(tracing::Level::DEBUG, || {
        sql_trace::configure(&db);
        db.execute_batch("CREATE TABLE test_sql_log(k TEXT UNIQUE);")
            .unwrap();
        let mut insert = db.prepare("INSERT INTO test_sql_log VALUES (?)").unwrap();
        for text in ["private-payload", "second"] {
            assert_eq!(insert.execute([text]).unwrap(), 1);
        }
        assert!(insert.execute(["private-payload"]).is_err());
        assert_eq!(scalar(&db, "SELECT COUNT(*) AS count FROM test_sql_log"), 2);
    });
    let output = logger.output();
    assert!(output.contains("row_updates=1 sql=INSERT INTO test_sql_log"));
    assert!(!output.contains("private-payload"));
    let worker = Log::default();
    worker.run(tracing::Level::DEBUG, || {
        assert_eq!(scalar(&db, "SELECT 42 AS value"), 42)
    });
    assert!(worker.output().contains("netnexus_sqlite"));
    assert!(worker.output().contains("sql=SELECT 42 AS value"));
    assert_eq!(logger.output(), output);
}

#[test]
fn bmp_log_level_propagation() {
    let log = Log::default();
    let writer = Connection::open_in_memory().unwrap();
    let reader = Connection::open_in_memory().unwrap();
    for level in [
        tracing::Level::INFO,
        tracing::Level::DEBUG,
        tracing::Level::WARN,
    ] {
        log.run(level, || {
            for db in [&writer, &reader] {
                assert_eq!(sql_trace::configure(db), level == tracing::Level::DEBUG);
                assert_eq!(scalar(db, "SELECT 42"), 42);
            }
        });
    }
    assert_eq!(log.output().matches("SELECT 42").count(), 2);
}
