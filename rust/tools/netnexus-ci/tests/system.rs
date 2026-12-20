//! Cross-cutting cases from test/ci. These exercise the same libraries as the
//! headless and desktop processes, without starting Electron or a system daemon.
use netnexus_log::{FileSettings, LogLevel, LogSettings, Logger};
use netnexus_security::{Access, Role};
use serde_json::{json, Value};
use std::{fs, process, time::Duration};
use tempfile::tempdir;
use tracing_subscriber::prelude::*;

#[test]
fn arp_parser() {
    // Same 28-byte Ethernet/IPv4 request as arp_parser.js. The Rust inspector
    // starts at the Ethernet layer, so absolute offsets include its 14 bytes.
    let request = "0001 0800 06 04 0001 aabbccddeeff c0a80164 000000000000 c0a80101";
    let header = "ffffffffffff aabbccddeeff 0806";
    let data =
        netnexus_codec_packet::parse(&json!({"packetData":format!("{header} {request}")})).unwrap();
    let nodes = data["tree"]["children"].as_array().unwrap();
    assert_eq!(nodes.len(), 2);
    assert_eq!(nodes[0]["name"], "Ethernet II");
    let arp = &nodes[1];
    assert_eq!(arp["name"], "ARP Packet");
    assert_eq!(arp["offset"], 14);
    assert_eq!(arp["length"], 28);
    let fields = arp["children"].as_array().unwrap();
    let expected = [
        ("Hardware Type", "1 (Ethernet)", 2),
        ("Protocol Type", "0x0800 (IPv4)", 2),
        ("Hardware Address Length", "6 bytes", 1),
        ("Protocol Address Length", "4 bytes", 1),
        ("Operation", "1 (ARP Request)", 2),
        ("Sender Hardware Address", "AA:BB:CC:DD:EE:FF", 6),
        ("Sender Protocol Address", "192.168.1.100", 4),
        ("Target Hardware Address", "00:00:00:00:00:00", 6),
        ("Target Protocol Address", "192.168.1.1", 4),
    ];
    let mut pos = 14;
    assert_eq!(fields.len(), expected.len());
    for (field, (name, value, len)) in fields.iter().zip(expected) {
        assert_eq!(field["name"], name);
        assert_eq!(field["value"], value);
        assert_eq!(field["offset"], pos);
        assert_eq!(field["length"], len);
        pos += len;
    }
    assert!(
        netnexus_codec_packet::parse(&json!({"packetData":format!("{header} 00010800")})).is_err()
    );
}

fn settings(size: u32, count: u32) -> LogSettings {
    LogSettings {
        log_level: LogLevel::Debug,
        files: FileSettings::from_storage(Some(size), Some(count)),
    }
}

#[test]
fn log_file_settings() {
    assert_eq!(LogSettings::default().log_level, LogLevel::Off);
    let files =
        |size, count| serde_json::to_value(FileSettings::from_storage(size, count)).unwrap();
    let defaults = json!({"logMaxSizeMb":5,"logMaxFiles":3});
    assert_eq!(files(None, None), defaults);
    assert_eq!(files(Some(0), Some(101)), defaults);
    assert_eq!(
        files(Some(16), Some(8)),
        json!({"logMaxSizeMb":16,"logMaxFiles":8})
    );
    assert_eq!(
        files(Some(1025), Some(8)),
        json!({"logMaxSizeMb":5,"logMaxFiles":8})
    );
    assert_eq!(
        files(Some(1024), Some(0)),
        json!({"logMaxSizeMb":1024,"logMaxFiles":3})
    );
    for (size, count) in [(1, 1), (1024, 100), (16, 8)] {
        let data = json!({"logMaxSizeMb":size,"logMaxFiles":count});
        assert_eq!(
            serde_json::from_value::<FileSettings>(data).unwrap(),
            settings(size, count).files
        );
    }
    for (size, count) in [
        (json!("100"), 1),
        (json!(0), 1),
        (json!(1025), 3),
        (json!(1), 0),
        (json!(1), 101),
    ] {
        assert!(serde_json::from_value::<FileSettings>(
            json!({"logMaxSizeMb":size,"logMaxFiles":count})
        )
        .is_err());
    }
    let dir = tempdir().unwrap();
    let logger = Logger::main(dir.path().to_owned());
    let sink = tracing_subscriber::registry().with(logger.clone());
    tracing::subscriber::with_default(sink, || {
        tracing::error!(target:"netnexus_test","disabled");
        logger.update(settings(16, 8));
        tracing::info!(target:"netnexus_test","enabled");
        tracing::debug!(target:"netnexus_sqlite","select-1");
        logger.update(LogSettings::default());
        tracing::error!(target:"netnexus_test","disabled");
    });
    logger.flush();
    let main = fs::read_to_string(dir.path().join("main.log")).unwrap();
    assert!(main.contains("enabled") && !main.contains("disabled") && !main.contains("select-1"));
    assert!(fs::read_to_string(dir.path().join("sqlite/main-main.log"))
        .unwrap()
        .contains("select-1"));
}

#[test]
fn log_file_rotation() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let log = Logger::main(root.to_owned());
    log.update(settings(1, 3));
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    let file = |suffix: &str| root.join(format!("protocol-bmp-output{suffix}.log"));
    let write = |message: &str| {
        log.stderr("bmp", 124, message);
        log.flush();
    };
    fs::write(file(".old"), "previous-release").unwrap();
    fs::write(file(".1a"), "unrelated-number").unwrap();
    fs::write(root.join("other.old.log"), "unrelated").unwrap();
    let record = |n| format!("record-{n} {}", "x".repeat(600 * 1024));
    write(&record(1));
    assert!(!file(".old").exists());
    assert_eq!(fs::read_to_string(file(".1")).unwrap(), "previous-release");
    for n in 2..=5 {
        write(&record(n));
    }
    for (suffix, index) in [("", 5), (".1", 4), (".2", 3)] {
        let data = fs::read_to_string(file(suffix)).unwrap();
        assert_eq!(data.lines().count(), 1);
        assert!(data.contains(&record(index)));
    }
    assert!(!file(".3").exists());
    log.update(settings(1, 2));
    log.flush();
    assert!(!file(".2").exists());
    log.update(settings(1, 1));
    write(&record(6));
    assert!(!file(".1").exists());
    assert!(fs::read_to_string(file("")).unwrap().contains(&record(6)));
    assert_eq!(fs::read_to_string(file(".1a")).unwrap(), "unrelated-number");
    assert_eq!(
        fs::read_to_string(root.join("other.old.log")).unwrap(),
        "unrelated"
    );
    log.update(settings(1, 2));
    let oversized = "z".repeat(1024 * 1024 + 1);
    write(&oversized);
    write("after-oversized");
    assert!(fs::read_to_string(file(".1")).unwrap().contains(&oversized));
    assert!(fs::read_to_string(file(""))
        .unwrap()
        .contains("after-oversized"));
    fs::remove_file(file(".1")).unwrap();
    fs::create_dir(file(".1")).unwrap();
    write(&record(7));
    write(&record(8));
    let cropped = fs::read_to_string(file("")).unwrap();
    assert!(cropped.contains(&record(8)) && cropped.len() < 1024 * 1024);
    assert!(file(".1").is_dir());
    assert_eq!(log.dropped(), 0);
}

#[test]
fn monitor_window() {
    let mut access = Access::new(None);
    let exchange = |a: &mut Access, r| {
        let code = a.issue(r);
        let token = a.exchange(&code).unwrap();
        assert!(a.exchange(&code).is_none());
        token
    };
    let operator = exchange(&mut access, Role::Operator);
    let process = exchange(&mut access, Role::ProcessMonitor);
    let syslog = exchange(&mut access, Role::Monitor);
    let one = Role::BmpMonitor("source-1".into());
    let two = Role::BmpMonitor("source-2".into());
    let old = exchange(&mut access, one.clone());
    let second = exchange(&mut access, two.clone());
    let current = exchange(&mut access, one.clone());
    assert!(access.authorize(&old).is_none());
    assert!(access.authorize(&current) == Some(one.clone()));
    assert!(access.authorize(&second) == Some(two.clone()));
    let pending = access.issue(one.clone());
    access.revoke(&one);
    assert!(access.exchange(&pending).is_none());
    assert!(access.authorize(&current).is_none());
    assert!(access.authorize(&second) == Some(two));
    assert!(access.authorize(&syslog) == Some(Role::Monitor));
    assert!(access.authorize(&process) == Some(Role::ProcessMonitor));
    assert!(access.authorize(&operator) == Some(Role::Operator));
}

#[tokio::test]
async fn process_resource_metrics() {
    let sampler = netnexus_process_metrics::Sampler::new(false);
    let pid = process::id();
    let snapshot = sampler
        .snapshot(vec![(pid, "duplicate".into()), (1, "unregistered".into())])
        .await
        .unwrap();
    assert_eq!(snapshot["summary"]["processCount"], 1);
    assert_eq!(snapshot["app"]["pid"], pid);
    assert_eq!(snapshot["runtime"]["kind"], "server");
    assert_eq!(snapshot["warmingUp"], true);
    assert_eq!(snapshot["processes"][0]["pid"], pid);
    assert_eq!(
        snapshot["summary"]["totalWorkingSetBytes"],
        snapshot["processes"][0]["workingSetBytes"]
    );
    assert_eq!(
        sampler
            .snapshot(vec![(pid, "duplicate".into()), (1, "unregistered".into())])
            .await
            .unwrap(),
        snapshot
    );
    tokio::time::sleep(Duration::from_millis(800)).await;
    let next = sampler.snapshot(vec![]).await.unwrap();
    assert_eq!(next["warmingUp"], false);
    assert_eq!(next["processes"][0]["key"], snapshot["processes"][0]["key"]);
    for field in ["totalCpuPercent", "totalWorkingSetBytes"] {
        assert!(next["summary"][field].as_f64().is_some_and(|v| v >= 0.0));
    }
    assert_eq!(
        next["systemMemory"]["totalBytes"].as_u64(),
        Some(
            next["systemMemory"]["freeBytes"].as_u64().unwrap()
                + next["systemMemory"]["usedBytes"].as_u64().unwrap()
        )
    );
    for forbidden in ["cmdline", "executablePath", "duplicate", "unregistered"] {
        assert!(!next.to_string().contains(forbidden));
    }
}

#[test]
fn tcp_auth_naming() {
    use netnexus_tcp_auth::validate;
    for name in ["md5", "TCP-MD5", "ao", "tcpAo", "unknown"] {
        assert!(validate(&json!({"authType":name})).is_err());
    }
    assert!(validate(&json!({"authType":"none"})).is_ok());
    let mut input = json!({"authType":"tcp-md5","profiles":[{"peer":"192.0.2.1","key":"demo"}]});
    validate(&input).unwrap();
    input["authType"] = Value::String("tcp-ao".into());
    assert!(validate(&input).is_err());
}
