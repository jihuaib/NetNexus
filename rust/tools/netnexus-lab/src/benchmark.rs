//! Keep historical drivers intact. Native samples have independent provenance
//! and must never be passed off as measurements made by those drivers.
mod audit;
mod bmp;
mod server;

use anyhow::{bail, ensure, Context, Result};
use chrono::Utc;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
};

const HELP: &str = r#"Usage: netnexus-lab benchmark <name> [options]

Native Rust measurement (run at the repository root)
  bgp-write-native      [--example=PATH] [--routes=1000000] [--rounds=3] [--output=FILE] [--keep]
  bmp-ingest-native     --output=FILE [--server=PATH] [--routes=1000000] [--rounds=3] [--keep]
  bmp-threads-native    same options, --routes must be divisible by 200
  bmp-audit-native      MEASUREMENT WORKING_DIRECTORY OUTPUT
                        [--sample] permits small runs, checked against their recorded size

The defaults use rust/target/release/examples/bgp_write and rust/target/release/netnexus-server.
Build the BGP example with cargo build --locked --release --manifest-path rust/Cargo.toml -p netnexus-bgp --example bgp_write.
Use npm run build:server for BMP. Use --keep to audit closed databases. Output files must be new.
Native reports record the Rust driver separately. Fixed historical comparisons use the original drivers below.

Original measurement / comparison commands (arguments forwarded unchanged)
  bgp-route-group-regeneration    bgp-route-scale          bgp-write
  bmp-persistence-ingest          bmp-repeated-ingest      bmp-route-scale
  bmp-rust-ingest                 bmp-rust-threads          bmp-stale-purge
  bmp-stale-purge-full-gc         rpki-sqlite-scale         audit-bmp-rust-ingest
  compare-bgp-write-baseline      compare-bmp-repeated-ingest-baseline
  compare-bmp-repeated-ingest-benchmarks                   compare-bmp-rust-ingest-baseline

These commands accept the original scripts/benchmarks file name too. They require the same
Node.js 16.20.2 / Electron / Python 3 environment as their original entry points.
"#;

const HISTORICAL: &[(&str, &str)] = &[
    (
        "bgp-route-group-regeneration",
        "bgp_route_group_regeneration_benchmark.js",
    ),
    ("bgp-route-scale", "bgp_route_scale_benchmark.js"),
    ("bgp-write", "bgp_write_benchmark.js"),
    (
        "bmp-persistence-ingest",
        "bmp_persistence_ingest_benchmark.js",
    ),
    ("bmp-repeated-ingest", "bmp_repeated_ingest_benchmark.js"),
    ("bmp-route-scale", "bmp_route_scale_benchmark.js"),
    ("bmp-rust-ingest", "bmp_rust_ingest_benchmark.js"),
    ("bmp-rust-threads", "bmp_rust_threads_benchmark.js"),
    ("bmp-stale-purge", "bmp_stale_purge_benchmark.js"),
    ("bmp-stale-purge-full-gc", "bmp_stale_purge_full_gc.js"),
    ("rpki-sqlite-scale", "rpki_sqlite_scale_benchmark.js"),
    ("audit-bmp-rust-ingest", "audit_bmp_rust_ingest.py"),
    (
        "compare-bgp-write-baseline",
        "compare_bgp_write_baseline.js",
    ),
    (
        "compare-bmp-repeated-ingest-baseline",
        "compare_bmp_repeated_ingest_baseline.js",
    ),
    (
        "compare-bmp-repeated-ingest-benchmarks",
        "compare_bmp_repeated_ingest_benchmarks.js",
    ),
    (
        "compare-bmp-rust-ingest-baseline",
        "compare_bmp_rust_ingest_baseline.js",
    ),
];

fn original(name: &str, args: &[String], root: &Path) -> Result<()> {
    let &(key, file) = HISTORICAL
        .iter()
        .find(|&&(key, file)| name == key || name == file)
        .with_context(|| format!("Unknown benchmark: {name}\n{HELP}"))?;
    let directory = root.join("scripts/benchmarks");
    let mut command = match key {
        "audit-bmp-rust-ingest" => Command::new("python3"),
        "bmp-persistence-ingest"
        | "bmp-repeated-ingest"
        | "bmp-route-scale"
        | "bmp-stale-purge"
        | "bmp-stale-purge-full-gc"
        | "rpki-sqlite-scale" => {
            // Resolve the installed Electron executable just as require('electron') does.
            let output = Command::new("node")
                .current_dir(root)
                .args(["-p", "require('electron')"])
                .output()?;
            ensure!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let mut cmd = Command::new(std::str::from_utf8(&output.stdout)?.trim());
            cmd.env("ELECTRON_RUN_AS_NODE", "1");
            if matches!(
                key,
                "bmp-route-scale" | "bmp-stale-purge" | "bmp-stale-purge-full-gc"
            ) {
                cmd.arg("--expose-gc");
            }
            cmd
        }
        _ => Command::new("node"),
    };
    if key == "bmp-stale-purge-full-gc" {
        command
            .arg("--require")
            .arg(directory.join(file))
            .arg(directory.join("bmp_stale_purge_benchmark.js"));
    } else {
        command.arg(directory.join(file));
    }
    let status = command
        .args(args)
        .status()
        .with_context(|| format!("starting {file}"))?;
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

const DEFAULT_ROUTES: usize = 1_000_000;
const DEFAULT_ROUNDS: usize = 3;
const MAX_BMP_ROUTES: usize = 10_000_000;

struct Options {
    routes: usize,
    rounds: usize,
    executable: PathBuf,
    keep: bool,
    output: Option<PathBuf>,
}

impl Options {
    fn new(args: &[String], root: &Path, bgp: bool) -> Result<Self> {
        let (flag, executable) = if bgp {
            ("--example=", "examples/bgp_write")
        } else {
            ("--server=", "netnexus-server")
        };
        let mut result = Self {
            routes: DEFAULT_ROUTES,
            rounds: DEFAULT_ROUNDS,
            executable: root
                .join("rust/target/release")
                .join(format!("{executable}{}", env::consts::EXE_SUFFIX)),
            keep: false,
            output: None,
        };
        for arg in args {
            if arg == "--keep" {
                result.keep = true;
            } else if let Some(value) = arg.strip_prefix("--routes=") {
                result.routes = value.parse().context("invalid --routes")?;
            } else if let Some(value) = arg.strip_prefix("--rounds=") {
                result.rounds = value.parse().context("invalid --rounds")?;
            } else if let Some(value) = arg.strip_prefix("--output=") {
                ensure!(
                    !value.is_empty() && !Path::new(value).try_exists()?,
                    "choose a new output filename"
                );
                result.output = Some(value.into());
            } else if let Some(value) = arg.strip_prefix(flag) {
                result.executable = value.into();
            } else {
                bail!("Invalid benchmark option: {arg}");
            }
        }
        let range = if bgp {
            100..=DEFAULT_ROUTES
        } else {
            1..=MAX_BMP_ROUTES
        };
        ensure!(
            range.contains(&result.routes) && result.rounds > 0,
            "expected {range:?} routes and positive rounds"
        );
        ensure!(bgp || result.output.is_some(), "--output=FILE is required");
        ensure!(
            result.executable.is_file(),
            "missing executable {}\n{HELP}",
            result.executable.display()
        );
        result.executable = result.executable.canonicalize()?;
        Ok(result)
    }
}

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn file_sha(file: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut fs::File::open(file)?, &mut hash)?;
    Ok(hex::encode(hash.finalize()))
}

fn fingerprints(root: &Path, bgp: bool) -> Result<Value> {
    fn collect(root: &Path, file: &Path, out: &mut Value) -> Result<()> {
        if file.is_dir() {
            for entry in fs::read_dir(file)? {
                let entry = entry?;
                if !entry.file_type()?.is_symlink() {
                    collect(root, &entry.path(), out)?;
                }
            }
        } else {
            let name = file
                .strip_prefix(root)?
                .to_string_lossy()
                .replace('\\', "/");
            out[name] = json!(file_sha(file)?);
        }
        Ok(())
    }
    let mut hashes = json!({});
    let mut paths = vec![
        "rust/Cargo.lock",
        "rust/Cargo.toml",
        "rust/tools/netnexus-lab/Cargo.toml",
        "rust/tools/netnexus-lab/src",
        "rust/shared/codec/bgp/src",
        "rust/shared/codec/wire/src",
    ];
    if bgp {
        paths.extend([
            "rust/sub-process/bgp/Cargo.toml",
            "rust/sub-process/bgp/src",
            "rust/sub-process/bgp/examples/bgp_write.rs",
        ]);
    } else {
        paths.extend([
            "rust/sub-process/bmp/Cargo.toml",
            "rust/sub-process/bmp/src",
            "rust/shared/codec/bmp/src",
            "rust/shared/route-storage/Cargo.toml",
            "rust/shared/route-storage/src",
        ]);
    }
    for path in paths {
        collect(root, &root.join(path), &mut hashes)?;
    }
    Ok(hashes)
}

fn save(path: &Path, data: &Value) -> Result<()> {
    let mut file = fs::File::create_new(path)?;
    serde_json::to_writer_pretty(&mut file, data)?;
    writeln!(file)?;
    Ok(())
}

fn summary(mut values: Vec<f64>, routes: usize) -> Value {
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    let median = (values[(values.len() - 1) / 2] + values[middle]) / 2.0;
    json!({"medianMs":median, "minMs":values[0], "maxMs":values.last(),
        "routesPerSecond":(routes as f64 * 1000.0 / median).round() as u64})
}

fn bgp_write(o: &Options, dir: &Path, report: &mut Value) -> Result<()> {
    let mut samples = Vec::new();
    let mut timings = Vec::new();
    for round in 0..o.rounds {
        let file = dir.join(format!("rust-{}.sqlite", round + 1));
        let child = Command::new(&o.executable)
            .arg(&file)
            .arg(o.routes.to_string())
            .output()?;
        ensure!(
            child.status.success(),
            "bgp_write: {}",
            String::from_utf8_lossy(&child.stderr)
        );
        let sample: Value = serde_json::from_slice(&child.stdout)?;
        ensure!(
            sample["routeCount"] == o.routes
                && sample["verifiedRows"] == o.routes
                && sample["batch"] == 5000
                && sample["pageSize"] == 25
                && sample["fileBytes"] == fs::metadata(file)?.len(),
            "BGP example verification failed"
        );
        let ms = sample["upsertMs"].as_f64().context("missing upsertMs")?;
        ensure!(ms > 0.0, "invalid upsert time");
        eprintln!("Round {} rust: {ms} ms", round + 1);
        timings.push(ms);
        samples.push(sample);
    }
    report["results"] = json!(samples);
    report["summary"] = summary(timings, o.routes);
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    let Some((name, args)) = args.split_first() else {
        print!("{HELP}");
        return Ok(());
    };
    if matches!(name.as_str(), "--help" | "-h" | "help") {
        print!("{HELP}");
        return Ok(());
    }
    if name.ends_with("-native") && args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print!("{HELP}");
        return Ok(());
    }
    if name == "bmp-audit-native" {
        return audit::run(args);
    }
    let here = env::current_dir()?;
    let root = here
        .ancestors()
        .chain(Path::new(env!("CARGO_MANIFEST_DIR")).ancestors())
        .find(|p| p.join("scripts/benchmarks").is_dir() && p.join("rust/Cargo.toml").is_file())
        .context("run this benchmark in the NetNexus checkout")?;
    let bgp = name == "bgp-write-native";
    let threads = name == "bmp-threads-native";
    if !bgp && !threads && name != "bmp-ingest-native" {
        return original(name, args, root);
    }
    let options = Options::new(args, root, bgp)?;
    let temp = tempfile::Builder::new()
        .prefix(if bgp {
            "netnexus-bgp-write-"
        } else {
            "netnexus-bmp-rust-"
        })
        .tempdir()?;
    let work = temp.path().to_owned();
    if options.keep {
        let _ = temp.keep();
    }
    eprintln!("Working directory: {}", work.display());
    let driver = env::current_exe()?;
    let head = Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned());
    let mut report = json!({
        "driver":name, "commit":head, "startedAt":Utc::now().to_rfc3339(), "routeCount":options.routes,
        "rounds":options.rounds, "sourceSHA256":fingerprints(root,bgp)?,
        "measurementSha256": file_sha(&driver)?, "binarySha256":file_sha(&options.executable)?,
        "system":{"platform":env::consts::OS, "arch":env::consts::ARCH}
    });
    if bgp {
        bgp_write(&options, &work, &mut report)?;
    } else {
        bmp::run(&options, threads, &work, &mut report)?;
    }
    report["finishedAt"] = json!(Utc::now().to_rfc3339());
    ensure!(
        report["sourceSHA256"] == fingerprints(root, bgp)?
            && report["binarySha256"] == file_sha(&options.executable)?
            && report["measurementSha256"] == file_sha(&driver)?,
        "sources or binaries changed during measurement"
    );
    if let Some(file) = options.output {
        save(&file, &report)?;
        println!("DONE {}", report["summary"]);
    } else {
        println!("{}", serde_json::to_string_pretty(&report)?);
    }
    Ok(())
}
