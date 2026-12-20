//! Compare the frozen Electron case inventory with Cargo and Playwright discovery.
//! Discovery is a consistency check. It does not run the cases or establish parity.
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
    process::{Command, ExitCode},
};

mod report;

const SUITES: &[&str] = &[
    "scripts/rust-e2e",
    "scripts/rust-interop",
    "scripts/rust-vlan",
    "scripts/rust-huawei",
    "scripts/rust-desktop",
    "scripts/rust-powershell",
];

fn discover(root: &Path, program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "{program} discovery failed\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    String::from_utf8(output.stdout).map_err(|e| e.to_string())
}

fn originals(root: &Path) -> Result<BTreeSet<String>, String> {
    let mut sources = BTreeSet::new();
    for (dir, suffix) in [
        ("ci", ".js"),
        ("e2e", ".spec.js"),
        ("integration/bgp", ".js"),
    ] {
        for entry in fs::read_dir(root.join("test").join(dir)).map_err(|e| e.to_string())? {
            let path = entry.map_err(|e| e.to_string())?.path();
            let name = path.file_name().unwrap().to_string_lossy();
            if path.is_file() && name.ends_with(suffix) && !(dir == "ci" && name == "run-tests.js")
            {
                sources.insert(format!("{dir}/{name}"));
            }
        }
    }
    Ok(sources)
}

fn check_discovery(root: &Path, targets: &[(&str, &str)]) -> Result<(), String> {
    let cargo = discover(
        root,
        env!("CARGO"),
        &[
            "test",
            "--locked",
            "--manifest-path",
            "rust/Cargo.toml",
            "--",
            "--list",
        ],
    )?;
    let tests: BTreeSet<_> = cargo
        .lines()
        .filter_map(|s| s.strip_suffix(": test"))
        .filter_map(|s| s.rsplit("::").next())
        .collect();
    let mut discovered = BTreeSet::new();
    for suite in SUITES {
        let browser = discover(
            root,
            "node",
            &[
                "node_modules/@playwright/test/cli.js",
                "test",
                "--config",
                &format!("{suite}/playwright.config.js"),
                "--list",
            ],
        )?;
        for line in browser.lines() {
            if let Some((file, _)) = line.trim().split_once(".spec.js:") {
                let file = file.rsplit(" › ").next().unwrap();
                discovered.insert(format!("{suite}/{file}.spec.js"));
            }
        }
    }
    for (name, target) in targets {
        if let Some((_, case)) = target.split_once('#') {
            if !tests.contains(case) {
                return Err(format!("Cargo did not discover {name} → {target}"));
            }
        } else if !discovered.contains(*target) {
            return Err(format!("Playwright did not discover {name} → {target}"));
        }
    }
    Ok(())
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(1).collect();
    let mode = match args.as_slice() {
        [] => "",
        [arg] if matches!(arg.as_str(), "--inventory" | "--strict" | "--report") => arg.as_str(),
        _ => return Err("usage: netnexus-ci [--inventory | --strict | --report]".into()),
    };
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = package.ancestors().nth(3).unwrap();
    let mut sources = originals(root)?;
    let mut catalog = String::new();
    for file in [
        "bgp.tsv",
        "bmp.tsv",
        "services.tsv",
        "system.tsv",
        "browser.tsv",
    ] {
        let rows = fs::read_to_string(package.join(file)).map_err(|e| format!("{file}: {e}"))?;
        catalog.push_str(&rows);
        catalog.push('\n');
    }
    let mut targets = Vec::new();
    let mut counts = BTreeMap::<(&str, &str), usize>::new();
    let mut open = 0;
    let mut entries = Vec::new();
    for line in catalog
        .lines()
        .filter(|s| !s.starts_with('#') && !s.is_empty())
    {
        let parts = line.split('\t').collect::<Vec<_>>();
        let [name, status, target, detail] = parts.as_slice() else {
            return Err(format!("invalid row {line}"));
        };
        if !sources.remove(*name) {
            return Err(format!("duplicate or missing original {name}"));
        }
        if detail.trim().is_empty() {
            return Err(format!("missing evidence for {name}"));
        }
        match *status {
            "covered" | "partial" | "peer" | "unverified" => {
                for target in target.split('|') {
                    if let Some((path, case)) = target.split_once('#') {
                        if !path.starts_with("rust/")
                            || !path.ends_with(".rs")
                            || !fs::read_to_string(root.join(path))
                                .map_err(|e| format!("{path}: {e}"))?
                                .contains(&format!("fn {case}("))
                        {
                            return Err(format!("invalid Rust target {name} → {target}"));
                        }
                    } else if !SUITES.iter().any(|suite| {
                        target
                            .rsplit_once('/')
                            .is_some_and(|(dir, _)| dir == *suite)
                    }) || !target.ends_with(".spec.js")
                        || !root.join(target).is_file()
                    {
                        return Err(format!("invalid browser target {name} → {target}"));
                    }
                    targets.push((*name, target));
                }
            }
            "blocked" | "electron" if *target == "-" => {}
            _ => return Err(format!("invalid status or target for {name}")),
        }
        entries.push((*name, *status, *target, *detail));
        if *status != "covered" {
            open += 1;
        }
        *counts
            .entry((name.split('/').next().unwrap(), status))
            .or_default() += 1;
    }
    if !sources.is_empty() {
        return Err(format!("missing mappings: {sources:?}"));
    }
    for ((kind, status), count) in counts {
        println!("{kind:<12} {status:<10} {count:>3}");
    }
    println!("仍有 {open} 个源文件未确认完全等价。行为验证需运行测试。");
    if mode == "--inventory" {
        println!("仅核对清单、路径与函数名，未检查 Cargo 和 Playwright 测试发现。");
        return Ok(());
    }
    check_discovery(root, &targets)?;
    println!("已核对 Cargo 和 Playwright 测试发现。");
    if mode == "--report" {
        let output = package.join("STATUS.md");
        let body = report::render(&mut entries);
        fs::write(&output, body).map_err(|e| e.to_string())?;
        println!("已写入 {}", output.display());
    }
    if mode == "--strict" && open != 0 {
        return Err("strict parity check failed".into());
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
