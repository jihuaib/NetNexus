//! Tiny, isolated SQLite workloads for the native report auditor.
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn snapshot(dir: &Path, kind: &str) -> Value {
    let base = dir.join(format!("{kind}-0")).join("bmp");
    fs::create_dir_all(&base).unwrap();
    let path = base.join("routes-v2.sqlite3");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "
        CREATE TABLE scopes(seq,generation,active,stale);
        CREATE TABLE history(scope,generation,remaining);
        CREATE TABLE routes(scope,generation,prefix,seen,nlri,attr,meta);
        CREATE TABLE attributes(id,refs);
        CREATE TABLE annotations(id,refs);
        INSERT INTO scopes VALUES(1,2,0,3);
        INSERT INTO history VALUES(1,1,3);
        INSERT INTO routes VALUES
            (1,1,'203.0.1.0/24',100,X'18CB0001',1,1),
            (1,1,'203.0.2.0/24',200,X'18CB0002',1,1),
            (1,1,'10.0.0.0/24',190,X'180A0000',1,1);
        INSERT INTO attributes VALUES(1,3);
        INSERT INTO annotations VALUES(1,3);
    ",
    )
    .unwrap();
    drop(db);
    json!({"kind":kind, "round":0, "database":"routes-v2.sqlite3","fileBytes":fs::metadata(path).unwrap().len()})
}

fn audit(dir: &Path, report: &Value, output: &str, sample: bool) -> Output {
    let input = dir.join("input.json");
    fs::write(&input, serde_json::to_vec(report).unwrap()).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_netnexus-lab"));
    command
        .args(["benchmark", "bmp-audit-native"])
        .arg(input)
        .arg(dir)
        .arg(dir.join(output));
    if sample {
        command.arg("--sample");
    }
    command.output().unwrap()
}

#[test]
fn closed_snapshot_is_read_only_and_audited_without_replacing_reports() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut report = json!({"routeCount":1,"rounds":1,"fixtures":{"peer":{},"loc-rib":{}},
        "closedFiles":[snapshot(dir,"peer"),snapshot(dir,"loc-rib")]});
    let file = dir.join("peer-0/bmp/routes-v2.sqlite3");
    let original = fs::read(&file).unwrap();
    // The normal historical audit still requires three full rounds.
    assert!(!audit(dir, &report, "result.json", false).status.success());
    let sample = audit(dir, &report, "result.json", true);
    assert!(
        sample.status.success(),
        "{}",
        String::from_utf8_lossy(&sample.stderr)
    );
    let result: Value =
        serde_json::from_slice(&fs::read(dir.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["summary"]["verifiedReplays"], 2);
    assert_eq!(result["summary"]["totalRows"], 6);
    assert_eq!(result["summary"]["postStopStale"], 6);
    assert_eq!(fs::read(&file).unwrap(), original);
    assert!(!audit(dir, &report, "result.json", true).status.success());

    let wal = file.with_file_name("routes-v2.sqlite3-wal");
    fs::write(&wal, b"pending").unwrap();
    assert!(!audit(dir, &report, "rejected.json", true).status.success());
    fs::remove_file(wal).unwrap();
    let db = Connection::open(&file).unwrap();
    db.execute("UPDATE attributes SET refs = 2", []).unwrap();
    drop(db);
    let invalid = audit(dir, &report, "rejected.json", true);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("reference mismatch"));
    report["closedFiles"][0]["database"] = json!("../routes-v2.sqlite3");
    let invalid = audit(dir, &report, "rejected.json", true);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("unknown database path"));
    assert!(!dir.join("rejected.json").exists());
}

#[test]
fn benchmark_names_are_limited_to_registered_drivers() {
    let output = Command::new(env!("CARGO_BIN_EXE_netnexus-lab"))
        .args(["benchmark", "../mockBmpClient.js"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Unknown benchmark"));
}
