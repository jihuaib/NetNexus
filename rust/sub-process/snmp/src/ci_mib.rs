use super::{mib::Mib, Snmp};
use async_snmp::{Value as Smi, VarBind};
use serde_json::{json, Value};
use std::{collections::HashSet, sync::Arc, time::Duration};
use tokio::{sync::broadcast::Receiver, time::timeout};

const DEMO: &str = include_str!("../../../../scripts/manual/snmp/mibs/NETNEXUS-DEMO-MIB.mib");
const STATUS: &str = "1.3.6.1.4.1.55555.1.2.1.1.3.1";
const COUNTER: &str = "1.3.6.1.4.1.55555.1.1.2.0";

fn file(path: &str, source: &str) -> Value {
    json!({"filePath":path,"source":source})
}

fn simple(path: &str, module: &str, symbol: &str, id: usize) -> Value {
    file(
        path,
        &format!(
            "{module} DEFINITIONS ::= BEGIN
IMPORTS enterprises FROM SNMPv2-SMI;
{symbol} OBJECT IDENTIFIER ::= {{ enterprises {id} }}
END
"
        ),
    )
}

fn batch(n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| {
            let name = format!("NETNEXUS-LARGE-{i:03}-MIB");
            simple(
                &format!("large/{name}.mib"),
                &name,
                &format!("netNexusLarge{i:03}"),
                91000 + i,
            )
        })
        .collect()
}

async fn completed(events: &mut Receiver<Value>, id: &str) -> Vec<Value> {
    timeout(Duration::from_secs(3), async {
        let mut progress = vec![];
        loop {
            let mut event = events.recv().await.unwrap();
            if event["type"] != "mib:compileProgress" {
                continue;
            }
            let data = event["data"].take();
            assert_eq!(data["progressId"], id);
            let done = data["phase"] == "completed";
            progress.push(data);
            if done {
                return progress;
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn mib_progress_ipc() {
    let tmp = tempfile::tempdir().unwrap();
    let service = Snmp::new(true, tmp.path().to_owned());
    service.start(json!({})).await.unwrap();
    let mut events = service.subscribe();
    let first = simple("winner/DUP.mib", "SAME-MIB", "winner", 91301);
    let duplicate = simple("skipped/DUP.mib", "SAME-MIB", "skipped", 91302);
    let summary = service
        .operation(
            "compileMibs",
            json!({"progressId":"17-compile","files":[first,duplicate]}),
        )
        .await
        .unwrap();
    let progress = completed(&mut events, "17-compile").await;
    assert_eq!(summary["loadedFiles"].as_array().unwrap().len(), 1);
    assert_eq!(summary["skippedFiles"].as_array().unwrap().len(), 1);
    assert_eq!(
        progress.last().unwrap()["counts"],
        json!({"compiled":1,"skipped":1,"failed":0})
    );
    let cached = service
        .operation("compileMibs", json!({"progressId":"17-cache"}))
        .await
        .unwrap();
    assert_eq!(cached["cacheHit"], true);
    let progress = completed(&mut events, "17-cache").await;
    assert!(!progress.iter().any(|p| p["phase"] == "compiling"));
    service.stop().await.unwrap();
}

#[tokio::test]
async fn mib_worker_progress() {
    let tmp = tempfile::tempdir().unwrap();
    let service = Snmp::new(true, tmp.path().to_owned());
    service.start(json!({})).await.unwrap();
    let mut events = service.subscribe();
    let result = service
        .operation(
            "compileMibs",
            json!({"files":batch(6),"progressId":"worker"}),
        )
        .await
        .unwrap();
    assert_eq!(result["loadedFiles"].as_array().unwrap().len(), 6);
    let progress = completed(&mut events, "worker").await;
    let last = progress.last().unwrap();
    assert_eq!(last["completed"], 6);
    assert_eq!(last["total"], 6);
    assert_eq!(last["counts"], json!({"compiled":6,"skipped":0,"failed":0}));
    drop(events);
    assert_eq!(service.events.receiver_count(), 0);
    service
        .operation("compileMibs", json!({"force":true}))
        .await
        .unwrap();
    assert_eq!(service.events.receiver_count(), 0);
    service.stop().await.unwrap();
}

#[tokio::test]
async fn mib_source_read() {
    let tmp = tempfile::tempdir().unwrap();
    let service = Snmp::new(true, tmp.path().to_owned());
    let req = json!({"filePath":"mibs/DEMO-MIB.mib"});
    assert!(service
        .operation("getMibSource", req.clone())
        .await
        .unwrap_err()
        .contains("未启动"));
    assert_eq!(service.snapshot().await["running"], false);
    service.start(json!({})).await.unwrap();
    let demo = simple("mibs/DEMO-MIB.mib", "DEMO-MIB", "demoRoot", 99990);
    service
        .operation("uploadMibs", json!({"uploadId":"demo","files":[demo]}))
        .await
        .unwrap();
    assert!(service
        .operation("getMibSource", req.clone())
        .await
        .is_err());
    service
        .operation("compileMibs", json!({"uploadId":"demo"}))
        .await
        .unwrap();
    let source = service.operation("getMibSource", req).await.unwrap();
    assert_eq!(source["fileName"], "DEMO-MIB.mib");
    assert!(source["source"]
        .as_str()
        .unwrap()
        .contains("DEMO-MIB DEFINITIONS ::= BEGIN"));
    for path in [
        "",
        "mibs/not-mib.json",
        "mibs/missing.mib",
        "../DEMO-MIB.mib",
        "/tmp/DEMO-MIB.mib",
        "mibs",
    ] {
        assert!(service
            .operation("getMibSource", json!({"filePath":path}))
            .await
            .is_err());
    }
    assert!(service
        .operation(
            "uploadMibs",
            json!({"uploadId":"large","files":[file("large.mib",&"a".repeat(16*1024*1024+1))]})
        )
        .await
        .unwrap_err()
        .contains("16MB"));
    service.stop().await.unwrap();
}

#[tokio::test]
async fn mib_registry_compile() {
    let tmp = tempfile::tempdir().unwrap();
    let mib = Arc::new(Mib::new(tmp.path().to_owned()));
    let root = simple("TEST-ROOT-MIB.mib", "TEST-ROOT-MIB", "testRoot", 99990);
    let child = file(
        "TEST-CHILD-MIB.mib",
        "TEST-CHILD-MIB DEFINITIONS ::= BEGIN
IMPORTS testRoot FROM TEST-ROOT-MIB;
testChild OBJECT IDENTIFIER ::= { testRoot 1 }
END
",
    );
    let source = r#"TEST-OBJECTS-MIB DEFINITIONS ::= BEGIN
IMPORTS testChild FROM TEST-CHILD-MIB OBJECT-TYPE, Integer32 FROM SNMPv2-SMI;
testValue OBJECT-TYPE
    SYNTAX Integer32
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "A test scalar"
    ::= { testChild 1 }
END
"#;
    let objects = file("TEST-OBJECTS-MIB.mib", source);
    let mut events = mib.subscribe();
    let result = mib
        .operation("compileMibs", json!({"files":[objects,child,root]}))
        .await
        .unwrap();
    assert_eq!(result["failedFiles"], json!([]));
    let names = result["loadedFiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["fileName"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "TEST-ROOT-MIB.mib",
            "TEST-CHILD-MIB.mib",
            "TEST-OBJECTS-MIB.mib"
        ]
    );
    for name in ["TEST-ROOT-MIB", "TEST-CHILD-MIB", "TEST-OBJECTS-MIB"] {
        assert!(result["modules"].as_array().unwrap().contains(&json!(name)));
    }
    let oid = "1.3.6.1.4.1.99990.1.1.0";
    assert_eq!(
        mib.translate_oid(oid)["moduleQualifiedName"],
        "TEST-OBJECTS-MIB::testValue"
    );
    assert_eq!(
        std::iter::from_fn(|| events.try_recv().ok())
            .filter(|ev| ev["phase"] == "serializing")
            .count(),
        1
    );
    assert_eq!(
        mib.operation("compileMibs", json!({})).await.unwrap()["cacheHit"],
        true
    );
    assert!(!std::iter::from_fn(|| events.try_recv().ok()).any(|ev| ev["phase"] == "serializing"));
    drop(mib);
    let restored = Arc::new(Mib::new(tmp.path().to_owned()));
    assert_eq!(restored.summary()["cacheHit"], true);
    assert_eq!(
        restored.translate_oid(oid)["moduleQualifiedName"],
        "TEST-OBJECTS-MIB::testValue"
    );
    assert_eq!(
        restored
            .operation("compileMibs", json!({"force":true}))
            .await
            .unwrap()["cacheHit"],
        false
    );
    let changed = file(
        "TEST-OBJECTS-MIB.mib",
        &source.replace("A test scalar", "A changed scalar"),
    );
    assert_eq!(
        restored
            .operation("compileMibs", json!({"files":[changed]}))
            .await
            .unwrap()["cacheHit"],
        false
    );
    assert_eq!(
        restored.translate_oid(oid)["description"],
        "A changed scalar"
    );
}

#[tokio::test]
async fn mib_registry_large_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let mib = Arc::new(Mib::new(tmp.path().to_owned()));
    let mut events = mib.subscribe();
    let large = mib
        .operation(
            "compileMibs",
            json!({"files":batch(180),"requestedFiles":["large"]}),
        )
        .await
        .unwrap();
    assert_eq!(large["failedFiles"], json!([]));
    assert_eq!(large["skippedFiles"], json!([]));
    let names = large["loadedFiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["filePath"].as_str().unwrap())
        .collect::<HashSet<_>>();
    assert_eq!(names.len(), 180);
    assert_eq!(large["loadedFiles"].as_array().unwrap().len(), 180);
    let progress = std::iter::from_fn(|| events.try_recv().ok()).collect::<Vec<_>>();
    let batches = progress
        .iter()
        .filter_map(|v| v["batchSize"].as_u64())
        .collect::<Vec<_>>();
    assert!(batches.len() >= 2);
    assert!(batches.iter().all(|n| *n <= 128));
    let mut previous = 0;
    for p in &progress {
        if p["fileStatus"] == "compiled" {
            assert!(names.contains(p["filePath"].as_str().unwrap()));
        }
        let n = p["completed"].as_u64().unwrap();
        assert!(n >= previous && n <= p["total"].as_u64().unwrap());
        previous = n;
    }
    let last = progress.last().unwrap();
    assert_eq!(last["phase"], "completed");
    assert_eq!(last["completed"], 180);
    assert_eq!(
        last["counts"],
        json!({"compiled":180,"failed":0,"skipped":0})
    );
    let left = simple(
        "left/SHARED.mib",
        "NETNEXUS-SHARED-LEFT-MIB",
        "netNexusSharedLeft",
        91201,
    );
    let right = simple(
        "right/SHARED.mib",
        "NETNEXUS-SHARED-RIGHT-MIB",
        "netNexusSharedRight",
        91202,
    );
    let both = mib
        .operation(
            "compileMibs",
            json!({"files":[left,right],"requestedFiles":["left","right"]}),
        )
        .await
        .unwrap();
    assert_eq!(both["loadedFiles"].as_array().unwrap().len(), 2);
    assert_eq!(both["failedFiles"], json!([]));
    let first = simple(
        "winner/DUPLICATE.mib",
        "NETNEXUS-DUPLICATE-MIB",
        "netNexusDuplicateWinner",
        91301,
    );
    let second = simple(
        "skipped/DUPLICATE.mib",
        "NETNEXUS-DUPLICATE-MIB",
        "netNexusDuplicateSkipped",
        91302,
    );
    let result = mib
        .operation(
            "compileMibs",
            json!({"files":[first,second],"requestedFiles":["winner","skipped"]}),
        )
        .await
        .unwrap();
    assert_eq!(result["loadedFiles"][0]["filePath"], "winner/DUPLICATE.mib");
    assert_eq!(
        result["skippedFiles"][0]["filePath"],
        "skipped/DUPLICATE.mib"
    );
    assert_eq!(result["skippedFiles"][0]["status"], "skipped");
    assert!(result["skippedFiles"][0]["msg"]
        .as_str()
        .unwrap()
        .contains("重复"));
    let mut mixed = batch(40);
    mixed.push(file(
        "large/ZZ-BROKEN-MIB.mib",
        r#"NETNEXUS-BROKEN-MIB DEFINITIONS ::= BEGIN
IMPORTS OBJECT-TYPE, enterprises FROM SNMPv2-SMI;
netNexusBroken OBJECT-TYPE
    SYNTAX INTEGER
    MAX-ACCESS read-only
    STATUS current
    DESCRIPTION "Definition intentionally overwritten below"
    ::= { enterprises 91499 }
netNexusBroken ::= SEQUENCE { value INTEGER }
netNexusBrokenChild OBJECT IDENTIFIER ::= { netNexusBroken 1 }
END
"#,
    ));
    let result = mib
        .operation(
            "compileMibs",
            json!({"files":mixed,"requestedFiles":["large"]}),
        )
        .await
        .unwrap();
    assert_eq!(result["loadedFiles"].as_array().unwrap().len(), 40);
    assert_eq!(result["failedFiles"].as_array().unwrap().len(), 1);
    assert_eq!(
        result["failedFiles"][0]["filePath"],
        "large/ZZ-BROKEN-MIB.mib"
    );
    assert_eq!(
        std::iter::from_fn(|| events.try_recv().ok())
            .last()
            .unwrap()["counts"],
        json!({"compiled":40,"failed":1,"skipped":0})
    );
}

fn binding(mib: &Mib, oid: &str, value: Smi) -> Value {
    let mut binding =
        netnexus_snmp_codec::binding(&VarBind::new(oid.parse().unwrap(), value)).unwrap();
    super::enrich::varbind(mib, &mut binding, false);
    binding
}

#[tokio::test]
async fn snmp_value_formatting() {
    let tmp = tempfile::tempdir().unwrap();
    let mib = Arc::new(Mib::new(tmp.path().to_owned()));
    let demo = file("NETNEXUS-DEMO-MIB.mib", DEMO);
    let result = mib
        .operation("compileMibs", json!({"files":[demo]}))
        .await
        .unwrap();
    assert_eq!(result["failedFiles"], json!([]));
    for (raw, text, encoding, hex) in [
        (
            b"router-1".as_slice(),
            "router-1",
            "utf8",
            "726f757465722d31",
        ),
        ("接口一".as_bytes(), "接口一", "utf8", "e68ea5e58fa3e4b880"),
        (&[0, 1, 255, 65], "0001ff41", "hex", "0001ff41"),
    ] {
        let formatted = binding(&mib, COUNTER, Smi::OctetString(raw.to_owned().into()));
        assert_eq!(formatted["value"], text);
        assert_eq!(formatted["valueEncoding"], encoding);
        assert_eq!(formatted["valueHex"], hex);
        assert_eq!(formatted["rawValueLength"], raw.len());
    }
    // Keep the IF-MIB object under test independent of a Node installation.
    let interface = file(
        "IF-MIB.mib",
        r#"IF-MIB DEFINITIONS ::= BEGIN
IMPORTS OBJECT-TYPE, mib-2 FROM SNMPv2-SMI
        TruthValue FROM SNMPv2-TC;
ifMIB OBJECT IDENTIFIER ::= { mib-2 31 }
ifMIBObjects OBJECT IDENTIFIER ::= { ifMIB 1 }
ifXTable OBJECT IDENTIFIER ::= { ifMIBObjects 1 }
ifXEntry OBJECT IDENTIFIER ::= { ifXTable 1 }
ifPromiscuousMode OBJECT-TYPE
    SYNTAX TruthValue
    MAX-ACCESS read-write
    STATUS current
    DESCRIPTION "Whether this interface receives all frames."
    ::= { ifXEntry 16 }
END
"#,
    );
    let result = mib
        .operation("compileMibs", json!({"files":[interface]}))
        .await
        .unwrap();
    assert_eq!(result["failedFiles"], json!([]));
    let truth = binding(&mib, "1.3.6.1.2.1.31.1.1.1.16.1", Smi::Integer(2));
    assert_eq!(truth["enumName"], "false");
    assert_eq!(truth["displayValue"], "false (2)");
    let tree = mib
        .operation(
            "getMibTreeChildren",
            json!({"parentOid":"1.3.6.1.2.1.31.1.1.1"}),
        )
        .await
        .unwrap();
    let node = tree
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["oid"] == "1.3.6.1.2.1.31.1.1.1.16")
        .unwrap();
    assert_eq!(node["enumValues"], json!({"1":"true","2":"false"}));
    assert!(!node["description"].as_str().unwrap().is_empty());
    let translated = mib.translate_oid(STATUS);
    assert_eq!(
        translated["enumValues"],
        json!({"1":"up","2":"down","3":"testing"})
    );
    assert_eq!(translated["description"], "Writable demo interface status.");
    let tree = mib
        .operation(
            "getMibTreeChildren",
            json!({"parentOid":"1.3.6.1.4.1.55555.1.2.1.1"}),
        )
        .await
        .unwrap();
    let node = tree
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["oid"] == translated["matchedOid"])
        .unwrap();
    assert_eq!(node["enumValues"], translated["enumValues"]);
    assert_eq!(node["description"], translated["description"]);
    let status = binding(&mib, STATUS, Smi::Integer(2));
    assert_eq!(status["value"], "2");
    assert_eq!(status["enumName"], "down");
    assert_eq!(status["displayValue"], "down (2)");
    assert_eq!(status["oidInstance"], "1");
    assert_eq!(status["oidMacro"], "OBJECT-TYPE");
    assert_eq!(
        status["oidPath"],
        concat!(
            "iso.org.dod.internet.private.enterprises.netNexusDemoMIB.",
            "netNexusDemoObjects.demoTables.demoIfTable.demoIfEntry.demoIfStatus"
        )
    );
    for (oid, n) in [(STATUS, 99), (COUNTER, 72)] {
        let item = binding(&mib, oid, Smi::Integer(n));
        assert_eq!(item["value"], n.to_string());
        assert!(item.get("enumName").is_none());
        assert!(item.get("displayValue").is_none());
        assert_eq!(item["valueName"], "");
        assert_eq!(item["valueInstance"], "");
    }
    for (oid, name, instance) in [
        (COUNTER, "demoAgentCounter", "0"),
        (
            "1.3.6.1.4.1.55555.1.2.1.1.3.1.4.192.0.2.1",
            "demoIfStatus",
            "1.4.192.0.2.1",
        ),
    ] {
        let item = binding(&mib, COUNTER, Smi::ObjectIdentifier(oid.parse().unwrap()));
        assert_eq!(item["valueName"], format!("NETNEXUS-DEMO-MIB::{name}"));
        assert_eq!(item["valueInstance"], instance);
    }
    drop(mib);
    let restored = Mib::new(tmp.path().to_owned());
    assert_eq!(restored.summary()["cacheHit"], true);
    let cached = binding(&restored, STATUS, Smi::Integer(3));
    assert_eq!(cached["displayValue"], "testing (3)");
    assert_eq!(cached["oidPath"], status["oidPath"]);
}
