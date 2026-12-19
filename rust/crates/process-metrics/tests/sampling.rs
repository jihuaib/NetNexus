use netnexus_process_metrics::Sampler;
use std::{
    process::{self, Command, Stdio},
    time::Duration,
};

#[tokio::test]
async fn host_metrics_are_cached_and_use_monotonic_deltas() {
    let sampler = Sampler::new(false);
    let first = sampler.snapshot(vec![]).await.unwrap();
    assert_eq!(first["runtime"]["kind"], "server");
    assert_eq!(first["app"]["pid"], process::id());
    assert_eq!(first["summary"]["processCount"], 1);
    assert_eq!(first["warmingUp"], true);
    let host = &first["processes"][0];
    assert_eq!(host["pid"], process::id());
    assert!(host["workingSetBytes"].as_u64().unwrap() > 0);
    assert!(host["peakWorkingSetBytes"].as_u64() >= host["workingSetBytes"].as_u64());
    assert_eq!(
        first["summary"]["totalWorkingSetBytes"],
        host["workingSetBytes"]
    );
    let system = &first["systemMemory"];
    assert_eq!(
        system["freeBytes"].as_u64().unwrap() + system["usedBytes"].as_u64().unwrap(),
        system["totalBytes"].as_u64().unwrap()
    );
    assert_eq!(first, sampler.snapshot(vec![]).await.unwrap());
    tokio::time::sleep(Duration::from_millis(800)).await;
    let next = sampler.snapshot(vec![]).await.unwrap();
    assert_eq!(next["warmingUp"], false);
    assert_eq!(next["processes"][0]["key"], host["key"]);
    assert!(next["summary"]["totalCpuPercent"].as_f64().unwrap() >= 0.);
}

#[tokio::test]
async fn only_registered_live_children_appear_with_safe_labels() {
    #[cfg(unix)]
    let mut command = Command::new("cat");
    #[cfg(windows)]
    let mut command = {
        let mut cmd = Command::new("findstr.exe");
        cmd.arg("sample");
        cmd
    };
    let mut child = command
        .env("TEST_MARKER", "private-marker")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    let sampler = Sampler::new(true);
    let unrelated = vec![
        (1, "other".to_owned()),
        (process::id(), "override".to_owned()),
    ];
    let first = sampler.snapshot(unrelated).await.unwrap();
    assert_eq!(first["summary"]["processCount"], 1);
    assert_eq!(first["runtime"]["kind"], "desktop");
    let workers = vec![(pid, "FTP".into()), (pid, "FTP".into())];
    let with_worker = sampler.snapshot(workers.clone()).await.unwrap();
    child.wait().unwrap();
    assert_eq!(with_worker["summary"]["processCount"], 2);
    let rows = with_worker["processes"].as_array().unwrap();
    let worker = rows.iter().find(|row| row["pid"] == pid).unwrap();
    assert_eq!(worker["displayName"], "FTP");
    assert_eq!(worker["type"], "Utility");
    for forbidden in [
        "private-marker",
        "TEST_MARKER",
        "override",
        "cmdline",
        "executablePath",
    ] {
        assert!(!with_worker.to_string().contains(forbidden));
    }
    assert_eq!(
        sampler.snapshot(vec![]).await.unwrap()["summary"]["processCount"],
        1
    );
    assert_eq!(
        sampler.snapshot(workers).await.unwrap()["summary"]["processCount"],
        1
    );
}
