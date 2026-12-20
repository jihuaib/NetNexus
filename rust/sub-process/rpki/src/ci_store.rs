use super::{
    store::Store,
    Operation::{self, *},
};
use serde_json::{json, Value};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
};

fn run(store: &Store, op: Operation, input: Value) -> Value {
    store.execute(op, &input).unwrap().data
}
fn roa(prefix: &str, asn: u64, max: u8) -> Value {
    json!({"prefix":prefix,"asn":asn,"maxLength":max})
}
fn aspa(customer: u32, providers: &[u32], flags: u8) -> Value {
    json!({"customerAsn":customer.to_string(),"providerAsns":providers,"afiFlags":flags})
}
fn write(path: &Path, value: Value) {
    fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
}
fn temporary() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("rpki.sqlite")).unwrap();
    (dir, store)
}

#[test]
fn rpki_aspa_import() {
    let (root, store) = temporary();
    let item = run(
        &store,
        AddAspa,
        json!({"customer_asid":"AS65000","providers":["AS65002","65001","65001"],"afi":["ipv4","ipv6"]}),
    );
    assert_eq!(item["current"], aspa(65000, &[65002, 65001, 65001], 3));
    let item = run(
        &store,
        AddAspa,
        json!({"customerAsn":65010,"providerAsns":"","addressFamily":"IPv4"}),
    );
    assert_eq!(item["current"], aspa(65010, &[], 1));
    assert!(store
        .execute(
            AddAspa,
            &json!({"customerAsn":65000,"providerAsns":["bad"]})
        )
        .is_err());
    run(&store, DeleteAllAspa, json!({}));
    let file = root.path().join("wrapped-aspas.json");
    write(
        &file,
        json!({"data":[
            {"customerAsn":65000,"providerAsns":[65002,65001,65001],"afiFlags":3},
            {"customer_asn":"AS65010","provider_asns":"AS65020,65021","address_family":"IPv4"},
            {"customerAsn":65030,"providerAsns":["invalid"]}
        ]}),
    );
    let stats = run(&store, ImportAspa, json!({"filePath":file}));
    assert_eq!(stats["parsed"], 2);
    assert_eq!(stats["invalid"], 1);
    assert_eq!(stats["imported"], 2);
    let page = run(&store, Aspas, json!({}));
    assert_eq!(
        page["items"][0]["providerAsns"],
        json!([65002, 65001, 65001])
    );
    assert_eq!(page["items"][1], aspa(65010, &[65020, 65021], 1));
    fs::rename(&file, root.path().join("moved-wrapped.json")).unwrap();
    write(
        &file,
        json!([aspa(65100, &[65101], 3), aspa(65110, &[65111], 3)]),
    );
    assert_eq!(
        run(&store, ImportAspa, json!({"filePath":file}))["imported"],
        2
    );
    fs::rename(&file, root.path().join("moved-root.json")).unwrap();
    fs::write(&file, r#"[{"customerAsn":65200,"providerAsns":[65201]},"#).unwrap();
    assert!(store
        .execute(ImportAspa, &json!({"filePath":file}))
        .is_err());
    fs::rename(&file, root.path().join("moved-truncated.json")).unwrap();
    assert_eq!(run(&store, Aspas, json!({}))["total"], 4);
}

#[test]
fn rpki_roa_file_handles() {
    let (root, store) = temporary();
    let file = root.path().join("import-roas.json");
    let data = (0..20)
        .map(|i| roa(&format!("192.0.{i}.0/24"), 65000 + i, 24))
        .collect::<Vec<_>>();
    write(&file, json!({"roas":data}));
    let stats = run(&store, ImportRoa, json!({"filePath":file,"limit":3}));
    assert_eq!(stats["imported"], 3);
    assert_eq!(stats["total"], 3);
    fs::rename(&file, root.path().join("import-roas.moved.json")).unwrap();
    fs::write(&file, r#"{"roas":[{"prefix":"192.0.20.0/24","asn":65020},"#).unwrap();
    assert!(store.execute(ImportRoa, &json!({"filePath":file})).is_err());
    fs::rename(&file, root.path().join("truncated-roas.moved.json")).unwrap();
    assert_eq!(run(&store, Roas, json!({}))["total"], 3);
}

#[test]
fn rpki_sqlite_store() {
    let (root, store) = temporary();
    let database = root.path().join("rpki.sqlite");
    let db = rusqlite::Connection::open(&database).unwrap();
    let journal: String = db
        .pragma_query_value(None, "journal_mode", |r| r.get(0))
        .unwrap();
    assert_eq!(journal, "wal");
    for table in ["rpki_state", "rpki_roas", "rpki_aspas", "rpki_router_keys"] {
        assert!(db.table_exists(None, table).unwrap());
    }
    drop(db);
    assert_eq!(store.serial().unwrap(), 1);
    let first = json!({"ip":"192.0.2.0","mask":"24","maxLength":"24","asn":"64496","ipType":1});
    let inserted = run(&store, AddRoa, first.clone());
    assert_eq!(inserted["current"], first);
    for key in ["added", "inserted", "total"] {
        assert_eq!(inserted[key], 1);
    }
    assert!(store.execute(AddRoa, &first).is_err());
    assert_eq!(store.serial().unwrap(), 2);
    let batch = run(
        &store,
        AddRoa,
        json!([
            roa("198.51.100.0/24", 64497, 28),
            roa("2001:db8::/32", 64496, 64),
            roa("0.0.0.0/0", 0, 32),
            roa("2001:db8::1/128", 4294967295, 128),
            first
        ]),
    );
    assert_eq!(batch["inserted"], 4);
    assert_eq!(batch["added"], 4);
    assert_eq!(batch["skipped"], 1);
    assert_eq!(batch["total"], 5);
    let mut all = vec![];
    for (page, count) in [(1, 2), (2, 2), (3, 1), (4, 0)] {
        let result = run(&store, Roas, json!({"page":page,"pageSize":2}));
        assert_eq!(result["page"], page);
        assert_eq!(result["pageSize"], 2);
        assert_eq!(result["storageTotal"], 5);
        assert_eq!(result["total"], 5);
        let rows = result["items"].as_array().unwrap();
        assert_eq!(rows.len(), count);
        for row in rows {
            assert!(!all.contains(row));
            all.push(row.clone());
        }
    }
    for (filter, n) in [
        (json!({"ipType":2}), 2),
        (json!({"asn":"64496"}), 2),
        (json!({"prefixFilter":"198.51.100.0/24"}), 1),
        (
            json!({"ipType":2,"asn":"64496","prefixFilter":"2001:db8::/32"}),
            1,
        ),
    ] {
        let result = run(&store, Roas, filter);
        assert_eq!(result["total"], n);
        assert_eq!(result["storageTotal"], 5);
    }
    let before = store.serial().unwrap();
    for bad in [
        roa("192.0.2.0/33", 64496, 33),
        roa("192.0.2.0/24", 4294967296, 24),
        roa("2001:db8::/32", 64496, 129),
        json!([
            roa("203.0.113.0/24", 64500, 24),
            roa("invalid/24", 64500, 24),
            roa("203.0.114.0/24", 64500, 24)
        ]),
    ] {
        assert!(store.execute(AddRoa, &bad).is_err());
    }
    assert_eq!(store.serial().unwrap(), before);
    assert_eq!(run(&store, Roas, json!({}))["total"], 5);
    let initial = aspa(65000, &[65002, 65001, 65001], 3);
    assert_eq!(run(&store, AddAspa, initial.clone())["current"], initial);
    run(&store, AddAspa, aspa(65010, &[65011], 1));
    let updated = run(&store, AddAspa, aspa(65000, &[], 2));
    assert_eq!(updated["previous"], initial);
    assert_eq!(updated["overwritten"], 1);
    assert_eq!(updated["current"]["providerAsns"], json!([]));
    let before = store.serial().unwrap();
    assert_eq!(run(&store, AddAspa, aspa(65000, &[], 2))["changed"], 0);
    assert_eq!(store.serial().unwrap(), before);
    let result = run(
        &store,
        AddAspa,
        json!([
            aspa(65100, &[65101], 1),
            aspa(65100, &[65103, 65103, 65104], 3),
            aspa(65200, &[], 2),
            aspa(u32::MAX, &[0, u32::MAX, 0], 3)
        ]),
    );
    assert_eq!(result["inserted"], 3);
    assert_eq!(result["overwritten"], 1);
    assert_eq!(result["total"], 5);
    let records = run(&store, Aspas, json!({}));
    assert_eq!(
        records["items"][2]["providerAsns"],
        json!([65103, 65103, 65104])
    );
    assert_eq!(records["items"][4]["providerAsns"], json!([0, u32::MAX, 0]));
    let before = store.serial().unwrap();
    let invalid = json!([aspa(65100,&[1],1),{"customerAsn":65300,"providerAsns":[-1]},aspa(65400,&[65401],3)]);
    assert!(store.execute(AddAspa, &invalid).is_err());
    assert!(store.execute(DeleteAspa, &json!("AS")).is_err());
    assert_eq!(store.serial().unwrap(), before);
    assert_eq!(run(&store, Aspas, json!({})), records);
    drop(store);
    let store = Store::open(&database).unwrap();
    assert_eq!(store.serial().unwrap(), before);
    let mut snapshot = store.snapshot().unwrap();
    assert_eq!(snapshot.serial, before);
    let mut count = 0;
    loop {
        let batch = snapshot.next_batch(2).unwrap();
        if batch.is_empty() {
            break;
        }
        assert!(batch.len() <= 2000);
        count += batch.len();
    }
    assert_eq!(count, 10);
    drop(snapshot);
    assert_eq!(run(&store, DeleteRoa, first.clone())["previous"], first);
    assert!(store.execute(DeleteRoa, &first).is_err());
    assert_eq!(
        run(&store, DeleteAspa, json!(65000))["previous"]["providerAsns"],
        json!([])
    );
    assert!(store.execute(DeleteAspa, &json!(65000)).is_err());
    for op in [DeleteAllRoa, DeleteAllAspa] {
        assert_eq!(run(&store, op, json!({}))["deleted"], 4);
        assert_eq!(run(&store, op, json!({}))["deleted"], 0);
    }
    let file = root.path().join("import.json");
    write(
        &file,
        json!([roa("10.0.0.0/24", 64512, 24), roa("10.0.1.0/24", 64513, 24)]),
    );
    let limited = run(&store, ImportRoa, json!({"filePath":file,"limit":1}));
    assert_eq!(limited["imported"], 1);
    assert_eq!(limited["ignoredByLimit"], 1);
    write(
        &file,
        json!([aspa(65000, &[65001], 3), aspa(65000, &[65002], 1)]),
    );
    assert_eq!(
        run(&store, ImportAspa, json!({"filePath":file}))["changed"],
        1
    );
    assert_eq!(
        run(&store, Aspas, json!({}))["items"][0]["providerAsns"],
        json!([65002])
    );
    drop(store);
    rusqlite::Connection::open(&database)
        .unwrap()
        .pragma_update(None, "user_version", 9999)
        .unwrap();
    assert!(Store::open(&database).is_err());
}

#[test]
fn rpki_data_cleanup() {
    let (dir, store) = temporary();
    let unrelated = ["Program Data.json", "unrelated/keep.txt"];
    fs::create_dir(dir.path().join("unrelated")).unwrap();
    for file in unrelated {
        fs::write(dir.path().join(file), "fixture").unwrap();
    }
    run(&store, AddRoa, roa("192.0.2.0/24", 65000, 24));
    run(&store, AddAspa, aspa(65000, &[65001], 3));
    for expected in [1, 0] {
        for op in [DeleteAllRoa, DeleteAllAspa] {
            assert_eq!(run(&store, op, json!({}))["deleted"], expected);
        }
        for file in unrelated {
            assert_eq!(fs::read(dir.path().join(file)).unwrap(), b"fixture");
        }
    }
    drop(store);
    let reopened = Store::open(&dir.path().join("rpki.sqlite")).unwrap();
    for op in [Roas, Aspas] {
        assert_eq!(run(&reopened, op, json!({}))["total"], 0);
    }
}

#[test]
fn rpki_sqlite_concurrency() {
    const WRITES: u32 = 2000;
    const CHILD: &str = "NETNEXUS_RPKI_CI_WRITER_DIRECTORY";
    if let Some(dir) = std::env::var_os(CHILD) {
        let dir = Path::new(&dir);
        let base: u32 = std::env::var("NETNEXUS_RPKI_CI_ASN")
            .unwrap()
            .parse()
            .unwrap();
        let store = Store::open(&dir.join("rpki.sqlite")).unwrap();
        fs::write(dir.join(format!("ready-{base}")), []).unwrap();
        let start = std::time::Instant::now();
        while !dir.join("go").exists() {
            assert!(start.elapsed() < std::time::Duration::from_secs(20));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        for i in 0..WRITES {
            assert!(
                store
                    .execute(AddAspa, &aspa(base + i, &[65000], 3))
                    .unwrap()
                    .changed
            );
        }
        return;
    }
    let (dir, store) = temporary();
    let bases = [100000, 200000];
    let writers = bases.map(|base| {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "ci_store::rpki_sqlite_concurrency"])
            .env(CHILD, dir.path())
            .env("NETNEXUS_RPKI_CI_ASN", base.to_string())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    });
    let start = std::time::Instant::now();
    while !bases
        .iter()
        .all(|b| dir.path().join(format!("ready-{b}")).exists())
    {
        assert!(start.elapsed() < std::time::Duration::from_secs(20));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    fs::write(dir.path().join("go"), []).unwrap();
    for child in writers {
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
    assert_eq!(store.serial().unwrap(), 1 + WRITES * 2);
    assert_eq!(run(&store, Aspas, json!({}))["total"], WRITES * 2);
}
