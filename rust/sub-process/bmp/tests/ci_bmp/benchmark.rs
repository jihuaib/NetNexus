use super::*;
use sha2::{Digest, Sha256};

// Remove whitespace outside strings while preserving the historical JS
// report's object-key order, numeric spelling, and string contents.
fn compact_json(text: &str) -> String {
    let mut in_string = false;
    let mut escaped = false;
    text.chars()
        .filter(|&c| {
            if escaped {
                escaped = false;
            } else if c == '"' {
                in_string = !in_string;
            } else if c == '\\' && in_string {
                escaped = true;
            }
            in_string || !c.is_ascii_whitespace()
        })
        .collect()
}
fn timestamp(v: &Value) -> chrono::DateTime<chrono::FixedOffset> {
    chrono::DateTime::parse_from_rfc3339(v.as_str().unwrap()).unwrap()
}

#[test]
fn bmp_repeated_ingest_baseline() {
    let input = include_str!(
        "../../../../../scripts/benchmarks/baselines/bmp_repeated_ingest_1m_m4pro_20261003.json"
    );
    let report: Value = serde_json::from_str(input).unwrap();
    assert_eq!(
        hex::encode(Sha256::digest(compact_json(input))),
        "b7a6d86b7db318bcd9de5d2ecb2bb0030514a071494fae989b1748f0cd375e69"
    );
    assert!(report.get("directory").is_none());
    assert_eq!(report["label"], "bmp-review-routekey-delivery");
    assert_eq!(report["routeCount"], 1_000_000);
    assert_eq!(report["rounds"], 3);
    assert_eq!(report["packetRoutes"], 50);
    assert_eq!(report["attributeGroups"], 100);
    assert_eq!(report["analysisEnabled"], false);
    assert_eq!(report["method"],"loopback TCP until distinct final marker committed; one independent fresh database/process per kind/round");
    assert_eq!(
        report["settings"],
        json!({"threadCount":1,"persistenceBatchSize":5000,"persistenceFlushMs":20,"persistenceReadFenceTimeoutMs":30000,"persistenceSweepIntervalMs":3600000,"logLevel":"off"})
    );
    assert_eq!(report["system"]["platform"], "darwin");
    assert_eq!(report["system"]["arch"], "arm64");
    assert_eq!(report["system"]["cpu"], "Apple M4 Pro");
    let versions = &report["system"]["versions"];
    assert_eq!(versions["node"], "16.17.1");
    assert_eq!(versions["electron"], "22.3.27");
    assert_eq!(versions["modules"], "110");
    assert_eq!(
        report["fixtures"],
        json!({
            "peer":{"bytes":6380000,"sha256":"88fc63276f4fb06d506d65f31e1f0f725d954361c102013ebff5ead52c6ac339"},
            "loc-rib":{"bytes":6620000,"sha256":"995cc3ea40d012ab87a1eceb0ab65205a0cde4cf4d3ebf82d45fba6a511001a0"}
        })
    );
    let fingerprints = report["fingerprints"].as_object().unwrap();
    assert_eq!(fingerprints.len(), 5);
    for v in fingerprints.values() {
        assert_eq!(hex::decode(v.as_str().unwrap()).unwrap().len(), 32);
    }
    assert_eq!(
        fingerprints["scripts/benchmarks/bmp_repeated_ingest_benchmark.js"],
        "25c0e28d748a50e54023781ad9181615d2355dba2d7c88b71bb49d4d3c0004e6"
    );
    let started = timestamp(&report["startedAt"]);
    let finished = timestamp(&report["finishedAt"]);
    assert!(started < finished);
    let results = rows(&report["results"]);
    assert_eq!(results.len(), 12);
    let summary = rows(&report["summary"]);
    assert_eq!(summary.len(), 4);
    let rate = |ms: f64| (1_000_000_000.0 / ms).round() as u64;
    for (kind, expected) in [
        ("peer", [22277.999, 9658.896]),
        ("loc-rib", [23757.853, 11591.024]),
    ] {
        for (idx, phase) in ["first", "repeat"].into_iter().enumerate() {
            let mut timings = Vec::new();
            for round in 0..3 {
                let find = |phase: &str| {
                    results
                        .iter()
                        .find(|r| r["kind"] == kind && r["phase"] == phase && r["round"] == round)
                        .unwrap()
                };
                let sample = find(phase);
                assert_eq!(sample["label"], report["label"]);
                assert_eq!(sample["routes"], 1_000_000);
                assert_eq!(sample["fixtureBytes"], report["fixtures"][kind]["bytes"]);
                assert_eq!(sample["persistedTotal"], 1_000_001 + idx);
                let ms = sample["milliseconds"].as_f64().unwrap();
                assert!(ms > 0.0);
                assert_eq!(sample["routesPerSecond"], rate(ms));
                timings.push(ms);
                let seen = timestamp(&sample["sampleLastSeenAt"]);
                assert!(seen >= started && seen <= finished);
                if idx == 1 {
                    assert!(seen > timestamp(&find("first")["sampleLastSeenAt"]));
                }
            }
            timings.sort_by(f64::total_cmp);
            let row = summary
                .iter()
                .find(|r| r["kind"] == kind && r["phase"] == phase)
                .unwrap();
            assert_eq!(row["medianMs"], expected[idx]);
            assert_eq!(row["medianMs"], timings[1]);
            assert_eq!(row["minMs"], timings[0]);
            assert_eq!(row["maxMs"], timings[2]);
            assert_eq!(row["routesPerSecond"], rate(timings[1]));
        }
    }
}

#[test]
fn bmp_repeated_ingest_tcp() {
    const COUNT: usize = 5_000;
    const BATCH: usize = 50;
    for p in [remote(), local(0)] {
        let lab = Lab::new();
        let mut stream = lab.connect("ci");
        stream.write_all(&up(p)).unwrap();
        let payload = (0..COUNT)
            .step_by(BATCH)
            .flat_map(|first| announce(p, first, BATCH, 100 + (first / BATCH) as u32))
            .collect::<Vec<_>>();
        let mut previous = None;
        for round in 0..2 {
            stream.write_all(&payload).unwrap();
            stream
                .write_all(&announce(p, COUNT + round, 1, 500))
                .unwrap();
            lab.count("active", COUNT + round + 1);
            let page = lab.page(json!({"pageSize":1,"prefixExact":ip(COUNT+round).to_string()}));
            assert_eq!(page["total"], 1);
            assert_eq!(page["list"][0]["localPref"], 500);
            let mut samples = Vec::new();
            for index in [0, COUNT / 2, COUNT - 1] {
                let page = lab.page(json!({"prefixExact":ip(index).to_string(),"pageSize":1}));
                assert_eq!(page["total"], 1);
                let route = &page["list"][0];
                assert_eq!(route["localPref"], 100 + index / BATCH);
                assert_eq!(route["nextHop"], "192.0.2.1");
                assert_eq!(route["mask"], 24);
                assert_eq!(
                    route["scopeKind"],
                    if p.peer_type == bmp::peer_type::LOC_RIB {
                        "loc-rib"
                    } else {
                        "peer"
                    }
                );
                samples.push(timestamp(&route["lastSeenAt"]));
            }
            if let Some(before) = previous {
                for (after, earlier) in samples.iter().zip(before) {
                    assert!(*after > earlier);
                }
            }
            previous = Some(samples);
            consistent(&lab.db("ci"));
        }
        assert_eq!(lab.status()["writeFailures"], 0);
    }
}
