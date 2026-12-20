//! Reconcile closed BMP SQLite snapshots and the measured replay report.
//! All database handles are immutable. Only a new output file is written.
use super::{save, sha, DEFAULT_ROUNDS, DEFAULT_ROUTES, MAX_BMP_ROUTES};
use anyhow::{ensure, Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::{collections::BTreeSet, fs, path::Path, time::SystemTime};

const LEGACY: &str = "routes-v2.sqlite3";
const MARKERS: [&str; 2] = ["203.0.1.0/24", "203.0.2.0/24"];

fn snapshot(path: &Path) -> Result<(u64, SystemTime, u64)> {
    for suffix in ["-wal", "-journal"] {
        let mut aux = path.as_os_str().to_owned();
        aux.push(suffix);
        let aux = Path::new(&aux);
        ensure!(
            !aux.try_exists()? || fs::metadata(aux)?.len() == 0,
            "unclosed SQLite sidecar {}",
            aux.display()
        );
    }
    let meta = fs::metadata(path)?;
    #[cfg(unix)]
    let id = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(not(unix))]
    let id = 0;
    Ok((meta.len(), meta.modified()?, id))
}

fn verify_ref(db: &Connection, dictionary: &str, key: &str, total: usize) -> Result<Value> {
    // Both identifiers are internal constants. Compare keys as well as counts.
    let sql = format!("WITH actual AS (SELECT {key} id,count(*) refs FROM routes GROUP BY {key})
        SELECT count(*),sum(refs),
            (SELECT count(*) FROM (SELECT id,refs FROM actual EXCEPT SELECT id,refs FROM {dictionary})),
            (SELECT count(*) FROM (SELECT id,refs FROM {dictionary} EXCEPT SELECT id,refs FROM actual))
        FROM {dictionary}");
    let (groups, refs, missing, extra): (usize, usize, usize, usize) =
        db.query_row(&sql, [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
    ensure!(
        refs == total && missing == 0 && extra == 0,
        "{dictionary} reference mismatch"
    );
    Ok(json!({"groups":groups,"refs":refs}))
}

fn generations(db: &Connection, total: usize) -> Result<(usize, usize)> {
    let scalar = |sql: &str| db.query_row(sql, [], |row| row.get::<_, usize>(0));
    let scopes = scalar("SELECT count(*) FROM scopes")?;
    let history = scalar("SELECT count(*) FROM history")?;
    let mismatches = scalar("WITH actual AS (
        SELECT scope,generation,count(*) remaining FROM routes GROUP BY scope,generation
    ), bad_history AS (
        SELECT * FROM actual EXCEPT SELECT scope,generation,remaining FROM history
    ), bad_routes AS (
        SELECT scope,generation,remaining FROM history EXCEPT SELECT * FROM actual
    ), bad_scopes AS (
        SELECT seq FROM scopes LEFT JOIN actual ON seq=actual.scope
        GROUP BY seq HAVING active<>0 OR stale<>coalesce(sum(remaining),0)
            OR max(actual.generation)>=scopes.generation
    ) SELECT (SELECT count(*) FROM bad_history)+(SELECT count(*) FROM bad_routes)+(SELECT count(*) FROM bad_scopes)")?;
    ensure!(
        mismatches == 0
            && scalar("SELECT coalesce(sum(stale),0) FROM scopes")? == total
            && scalar("SELECT coalesce(sum(remaining),0) FROM history")? == total,
        "post-stop scope or generation history mismatch"
    );
    Ok((scopes, history))
}

fn replay(db: &Connection, offset: usize, count: usize) -> Result<Value> {
    let mut marker = db.prepare("SELECT seen FROM routes WHERE prefix=?")?;
    let mut read = |key| -> Result<i64> {
        let mut rows = marker.query([key])?;
        let time = rows.next()?.context("missing replay marker")?.get(0)?;
        ensure!(rows.next()?.is_none(), "duplicate marker {key}");
        Ok(time)
    };
    let [first, last] = [read(MARKERS[0])?, read(MARKERS[1])?];
    ensure!(first < last, "marker timestamps out of order");
    let (mut min, mut max) = (last, first);
    let mut found = vec![false; count];
    let mut query = db.prepare("SELECT prefix,seen,nlri FROM routes WHERE prefix NOT IN (?,?)")?;
    let mut rows = query.query(MARKERS)?;
    while let Some(row) = rows.next()? {
        let text = row.get_ref(0)?.as_str()?;
        let seen: i64 = row.get(1)?;
        let raw = row.get_ref(2)?.as_blob()?;
        let [24, a, b, c] = raw else {
            anyhow::bail!("invalid IPv4 /24 NLRI for {text}")
        };
        let index = (u32::from_be_bytes([0, *a, *b, *c]) as usize)
            .checked_sub((10 << 16) + offset)
            .context("prefix below range")?;
        ensure!(
            index < count && !found[index] && text == format!("{a}.{b}.{c}.0/24"),
            "unexpected or duplicate business prefix {text}"
        );
        ensure!(
            first < seen && seen <= last,
            "{text} outside replay interval"
        );
        found[index] = true;
        min = min.min(seen);
        max = max.max(seen);
    }
    ensure!(found.iter().all(|v| *v), "missing business prefixes");
    Ok(json!({
        "markersMs":{(MARKERS[0]):first,(MARKERS[1]):last},
        "businessRows":count, "verifiedReplays":count, "minSeenMs":min, "maxSeenMs":max
    }))
}

fn verify(root: &Path, item: &Value, clients: usize, count: usize) -> Result<(usize, Value)> {
    let kind = item["kind"].as_str().context("missing workload")?;
    let round = item["round"].as_u64().context("missing round")?;
    let name = item["database"].as_str().context("missing database")?;
    let source = name
        .strip_prefix("routes-v3.clients/")
        .and_then(|s| s.strip_suffix(".sqlite3"))
        .filter(|s| super::bmp::valid_source(s));
    ensure!(
        source.is_some() || (clients == 1 && name == LEGACY),
        "unknown database path"
    );
    let writer = if let Some(id) = source {
        super::bmp::writer_index(id, clients)?
    } else {
        0
    };
    let path = root
        .join(format!("{kind}-{round}"))
        .join("bmp")
        .join(name)
        .canonicalize()?;
    ensure!(
        path.starts_with(root),
        "database path outside measured directory"
    );
    let before = snapshot(&path)?;
    ensure!(
        item["fileBytes"] == before.0,
        "file size inconsistent with measurement"
    );
    let mut uri = reqwest::Url::from_file_path(&path)
        .map_err(|_| anyhow::anyhow!("invalid database path"))?;
    uri.set_query(Some("mode=ro&immutable=1"));
    let db = Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-98304;")?;
    let ok: String = db.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    ensure!(
        ok == "ok" && !db.prepare("PRAGMA foreign_key_check")?.exists([])?,
        "database integrity check failed: {ok}"
    );
    let total: usize = db.query_row("SELECT count(*) FROM routes", [], |r| r.get(0))?;
    ensure!(
        total == count + MARKERS.len(),
        "unexpected persisted total {total}"
    );
    if let Some(id) = source {
        for table in ["clients", "identity"] {
            let (n, stored): (usize, String) =
                db.query_row(&format!("SELECT count(*),src FROM {table}"), [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            ensure!(n == 1 && stored == id, "{table} source mismatch");
        }
    }
    let (scopes, history) = generations(&db, total)?;
    let mut row = replay(&db, writer * count, count)?;
    let extra = json!({"kind":kind,"round":round,"fileBytes":before.0,"integrityCheck":"ok","foreignKeyViolations":0,
        "totalRows":total,"scopeGroups":scopes,"active":0,"stale":total,"historyGroups":history,
        "historyRemaining":total,"attributes":verify_ref(&db,"attributes","attr",total)?,
        "annotations":verify_ref(&db,"annotations","meta",total)?});
    row.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    if let Some(id) = source {
        row["sourceId"] = json!(id);
        row["writerIndex"] = json!(writer);
    }
    drop(db);
    ensure!(
        snapshot(&path)? == before,
        "{} changed while reading",
        path.display()
    );
    Ok((writer, row))
}

pub(super) fn run(args: &[String]) -> Result<()> {
    let sample = args.iter().any(|arg| arg == "--sample");
    let paths: Vec<_> = args
        .iter()
        .filter(|arg| arg.as_str() != "--sample")
        .map(Path::new)
        .collect();
    let &[measurement, root, output] = paths.as_slice() else {
        anyhow::bail!("expected MEASUREMENT WORKING_DIRECTORY OUTPUT [--sample]")
    };
    ensure!(!output.try_exists()?, "choose a new output filename");
    let root = root.canonicalize()?;
    let raw = fs::read(measurement)?;
    let report: Value = serde_json::from_slice(&raw)?;
    let routes = usize::try_from(
        report["routeCount"]
            .as_u64()
            .context("missing routeCount")?,
    )?;
    let rounds = usize::try_from(report["rounds"].as_u64().context("missing rounds")?)?;
    ensure!(
        (1..=MAX_BMP_ROUTES).contains(&routes) && rounds > 0,
        "invalid workload"
    );
    ensure!(
        sample || (routes == DEFAULT_ROUTES && rounds == DEFAULT_ROUNDS),
        "expected one million x 3 rounds"
    );
    let groups: &[(&str, usize)] = if report["fixtures"].get("peer-1").is_some() {
        &[("peer-1", 1), ("peer-2", 2), ("peer-4", 4)]
    } else {
        &[("peer", 1), ("loc-rib", 1)]
    };
    let fixtures = report["fixtures"].as_object().context("missing fixtures")?;
    ensure!(
        fixtures.len() == groups.len()
            && groups.iter().all(|(kind, _)| fixtures.contains_key(*kind)),
        "unexpected workloads"
    );
    let files = report["closedFiles"]
        .as_array()
        .context("missing closedFiles")?;
    let per_round = groups.iter().map(|(_, n)| *n).sum::<usize>();
    ensure!(
        rounds.checked_mul(per_round) == Some(files.len()),
        "missing or duplicate files"
    );
    let mut results = Vec::new();
    for &(kind, clients) in groups {
        ensure!(routes.is_multiple_of(clients), "unequal client shares");
        for round in 0..rounds {
            eprintln!("Checking {kind} {round}");
            let mut writers = BTreeSet::new();
            for item in files
                .iter()
                .filter(|v| v["kind"] == kind && v["round"] == round)
            {
                let (index, row) = verify(&root, item, clients, routes / clients)?;
                ensure!(writers.insert(index), "duplicate writer {index}");
                results.push(row);
            }
            ensure!(
                writers.len() == clients,
                "{kind} round {round} writer mismatch"
            );
        }
    }
    let replay = routes * groups.len() * rounds;
    let markers = results.len() * MARKERS.len();
    let total = replay + markers;
    let summary = json!({"databases":results.len(),"totalRows":total,"verifiedReplays":replay,"markerRows":markers,
        "postStopStale":total,"attributeRefs":total,"annotationRefs":total});
    save(
        output,
        &json!({"sqlite":rusqlite::version(),"measurementSHA256":sha(&raw),
        "auditScriptSHA256":sha(include_bytes!("audit.rs")), "sample":sample,"summary":summary,"results":results}),
    )?;
    println!("{summary}");
    Ok(())
}
