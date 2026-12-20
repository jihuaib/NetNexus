//! Resource samples for this Rust host and its registered direct child workers.
//! The transport never provides a PID, process name or executable path.
mod counters;

use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    env::consts::{ARCH, OS},
    process,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};
use tokio::{sync::Mutex, task::spawn_blocking};

const SAMPLE_SCHEMA_VERSION: u32 = 1;
const MAX_LABEL_BYTES: usize = 128;
const MILLIS_PER_SECOND: u64 = 1000;
const PERCENT: f64 = 100.;
const MILLIS_PER_PERCENT: f64 = MILLIS_PER_SECOND as f64 / PERCENT;

const MIN_INTERVAL: Duration = Duration::from_millis(750);
const MAX_INTERVAL: Duration = Duration::from_secs(30);
const MAX_WORKERS: usize = 256;

type Labels = BTreeMap<u32, String>;

pub struct Sampler {
    desktop: bool,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    system: Option<System>,
    previous: Option<Sample>,
}

struct Sample {
    tick: Instant,
    labels: Labels,
    counters: BTreeMap<u32, Counters>,
    snapshot: Value,
}

#[derive(Default)]
struct Counters {
    started: u64,
    cpu_ms: u64,
    peak: u64,
    wakeups: Option<u64>,
    private: Option<u64>,
}

impl Sampler {
    pub fn new(desktop: bool) -> Self {
        Self {
            desktop,
            state: Arc::default(),
        }
    }

    /// Labels come from the service's worker registry, never from OS command lines.
    pub async fn snapshot(&self, workers: Vec<(u32, String)>) -> Result<Value> {
        let desktop = self.desktop;
        let host = process::id();
        let mut labels = Labels::new();
        for (pid, label) in workers.into_iter().take(MAX_WORKERS) {
            if pid != 0
                && pid != host
                && label.len() <= MAX_LABEL_BYTES
                && !label.trim().is_empty()
                && label
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' ' | '+'))
            {
                labels.insert(pid, label);
            }
        }
        labels.insert(
            host,
            if desktop {
                "NetNexus Rust 桌面主进程"
            } else {
                "NetNexus Rust 服务端主进程"
            }
            .into(),
        );

        // Share a sample across windows, invalidating it immediately on worker changes.
        // Hold the owned guard in the blocking job even if an HTTP caller disconnects.
        let mut state = self.state.clone().lock_owned().await;
        if let Some(last) = &state.previous {
            if last.labels == labels && last.tick.elapsed() < MIN_INTERVAL {
                return Ok(last.snapshot.clone());
            }
        }
        spawn_blocking(move || state.collect(host, desktop, labels)).await?
    }
}

impl State {
    fn collect(&mut self, host: u32, desktop: bool, labels: Labels) -> Result<Value> {
        // sysinfo only prunes dead processes among refreshed PIDs. Release private
        // handles when a worker leaves the registry, even before its OS process exits.
        if self.system.as_ref().is_none_or(|system| {
            system
                .processes()
                .keys()
                .any(|pid| !labels.contains_key(&pid.as_u32()))
        }) {
            self.system = Some(System::new()?);
        }
        let system = self.system.as_mut().unwrap();
        system.refresh_memory();
        let pids: Vec<_> = labels.keys().copied().map(Pid::from_u32).collect();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            true,
            ProcessRefreshKind::nothing()
                .without_tasks()
                .with_cpu()
                .with_memory(),
        );
        let tick = Instant::now();
        let sampled_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        let previous = self.previous.as_ref();
        let interval = previous
            .map(|s| tick.duration_since(s.tick))
            .filter(|span| !span.is_zero() && *span <= MAX_INTERVAL);
        let mut counters = BTreeMap::new();
        let mut rows = Vec::new();
        let mut total_cpu = 0.;
        let mut total_peak = 0;
        let mut total_memory = 0;

        for (&pid, name) in &labels {
            let Some(process) = system.process(Pid::from_u32(pid)) else {
                continue;
            };
            let main = pid == host;
            // A worker could exit or its PID could be recycled during collection.
            if (!main && process.parent() != Some(Pid::from_u32(host)))
                || matches!(
                    process.status(),
                    ProcessStatus::Zombie | ProcessStatus::Dead
                )
            {
                continue;
            }
            let memory = process.memory();
            let mut current = Counters {
                started: process.start_time() * MILLIS_PER_SECOND,
                cpu_ms: process.accumulated_cpu_time(),
                peak: memory,
                ..Default::default()
            };
            counters::augment(pid, &mut current);
            let prior = previous
                .and_then(|s| s.counters.get(&pid))
                .filter(|old| old.started == current.started);
            if let Some(old) = prior {
                current.peak = current.peak.max(old.peak);
            }
            let (cpu, wakeups) = current.rates(prior, interval);
            total_cpu += cpu;
            total_memory += memory;
            total_peak += current.peak;
            rows.push(json!({
                "key": format!("{pid}:{}", current.started),
                "pid": pid,
                "type": if main { "Browser" } else { "Utility" },
                "typeLabel": if main { "主进程" } else { "辅助进程" },
                "displayName": name,
                "name": name,
                "serviceName": if main { "" } else { name.as_str() },
                "cpuPercent": cpu,
                "workingSetBytes": memory,
                "peakWorkingSetBytes": current.peak,
                "privateBytes": current.private,
                "idleWakeupsPerSecond": wakeups,
                "creationTime": (current.started > 0).then_some(current.started),
                "sandboxed": null,
                "integrityLevel": null
            }));
            counters.insert(pid, current);
        }
        ensure!(counters.contains_key(&host), "无法读取应用进程资源指标");
        let total = system.total_memory();
        ensure!(total > 0, "无法读取系统内存");
        let free = system.available_memory().min(total);
        let used = total - free;
        let snapshot = json!({
            "schemaVersion": SAMPLE_SCHEMA_VERSION,
            "sampledAt": sampled_at,
            "warmingUp": interval.is_none(),
            "app": {"name":"NetNexus","version":env!("CARGO_PKG_VERSION"),"pid":host},
            "runtime": {
                "kind": if desktop { "desktop" } else { "server" },
                "platform": match OS { "macos" => "darwin", "windows" => "win32", other => other },
                "arch": match ARCH { "x86_64" => "x64", "aarch64" => "arm64", "x86" => "ia32", other => other },
                "electronVersion":"","nodeVersion":"","chromeVersion":""
            },
            "summary": {
                "processCount": rows.len(), "totalCpuPercent": total_cpu,
                "totalWorkingSetBytes": total_memory, "totalPeakWorkingSetBytes": total_peak,
                "appMemoryPercent": total_memory as f64 * PERCENT / total as f64
            },
            "systemMemory": {
                "totalBytes": total, "freeBytes": free, "usedBytes": used,
                "usagePercent": used as f64 * PERCENT / total as f64,
                "swapTotalBytes": system.total_swap(), "swapFreeBytes": system.free_swap()
            },
            "processes": rows
        });
        self.previous = Some(Sample {
            tick,
            labels,
            counters,
            snapshot: snapshot.clone(),
        });
        Ok(snapshot)
    }
}

impl Counters {
    fn rates(&self, previous: Option<&Self>, interval: Option<Duration>) -> (f64, Option<i32>) {
        let Some((previous, interval)) = previous.zip(interval) else {
            return (0., self.wakeups.map(|_| 0));
        };
        // Accumulated CPU covers all threads. A multithreaded process can exceed 100%.
        let seconds = interval.as_secs_f64();
        let cpu =
            self.cpu_ms.saturating_sub(previous.cpu_ms) as f64 / (MILLIS_PER_PERCENT * seconds);
        // Match Chromium's integer events/second and initial zero on platforms that expose a counter.
        let wakeups = self.wakeups.map(|now| match previous.wakeups {
            Some(old) if old > 0 => (now.saturating_sub(old) as f64 / seconds).round() as i32,
            _ => 0,
        });
        (cpu, wakeups)
    }
}
