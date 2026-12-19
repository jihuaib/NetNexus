//! One isolated run. Use scripts/benchmarks/bgp_write_benchmark.js for the
//! three-round comparison with Electron and the recorded BGP write baseline.

// Compile the internal generator and RIB unchanged, including rib/ submodules,
// without exposing those modules in the public API of netnexus-bgp.
#[allow(dead_code)]
#[path = "../src"]
mod production {
    pub mod config;
    pub mod link_state;
    pub mod rib;
    pub mod route;
    pub mod rules;
    pub mod special;
}

use anyhow::{ensure, Context, Result};
use production::{config, link_state, rib, route, rules, special};
use serde_json::{json, Value};
use std::{collections::HashSet, net::Ipv4Addr, path::PathBuf, time::Instant};

const BATCH: u32 = 5_000;
const PAGE: u32 = 25;
const START: u32 = 0x0a00_0000;

fn ip(index: u32) -> Ipv4Addr {
    Ipv4Addr::from(START + index)
}

fn milliseconds(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn measure(db: &mut rusqlite::Connection, total: u32) -> Result<Value> {
    let start = Instant::now();
    for offset in (0..total).step_by(BATCH as usize) {
        let count = BATCH.min(total - offset);
        let input = json!({
            "prefix": ip(offset), "mask": 32, "pathId": 0, "count": count, "rd": "0:0",
            "localPref": 100, "med": 0, "origin": 0, "asPath": "65000 65001", "nextHop": "192.0.2.1"
        });
        let delta = rib::mutate(db, 1, &input, route::generate(1, &input)?, false)?;
        ensure!(delta["added"] == count, "unexpected insert count: {delta}");
    }
    let upsert_ms = milliseconds(start);
    ensure!(rib::count(db, 1)? == total as usize, "incorrect RIB count");
    let mut result = json!({
        "routeCount": total, "batch": BATCH, "pageSize": PAGE, "upsertMs": upsert_ms
    });
    let last = total.div_ceil(PAGE);
    let mut seen = HashSet::new();
    for (label, page) in [("firstMs", 1), ("middleMs", last / 2), ("lastMs", last)] {
        let args = [json!(1), json!(page), json!(PAGE), json!({"peerIp": ""})];
        let start = Instant::now();
        let rows = rib::page(db, 1, &args)?;
        result[label] = json!(milliseconds(start));
        let list = rows["list"].as_array().context("missing page rows")?;
        let expected = PAGE.min(total - (page - 1) * PAGE);
        ensure!(
            rows["total"] == total && list.len() == expected as usize,
            "bad page {page}"
        );
        for row in list {
            let addr: Ipv4Addr = serde_json::from_value(row["ip"].clone())?;
            ensure!(
                row["mask"] == 32
                    && (START..START + total).contains(&u32::from(addr))
                    && seen.insert(addr),
                "unexpected or duplicate prefix on page {page}: {row}"
            );
        }
    }

    let query = json!({"ip": ip(total / 2), "mask": 32, "pathId": 0, "rd": "0:0", "peerIp": ""});
    let start = Instant::now();
    let detail = rib::detail(db, 1, &query)?;
    result["detailMs"] = json!(milliseconds(start));
    ensure!(
        detail["nextHop"] == "192.0.2.1"
            && detail["asPath"] == "65000 65001"
            && detail["med"] == 0
            && detail["localPref"] == 100
            && detail["origin"] == 0
            && detail["ip"] == query["ip"]
            && detail["mask"] == 32
            && detail["pathId"] == 0
            && detail["rd"] == "0:0",
        "incorrect route detail: {detail}"
    );
    result["detail"] = detail;
    Ok(result)
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let file = PathBuf::from(args.next().context("usage: bgp_write NEW_DB [ROUTES]")?);
    let total = match args.next() {
        Some(count) => count.to_str().context("invalid route count")?.parse()?,
        None => 1_000_000,
    };
    ensure!(
        args.next().is_none() && (100..=1_000_000).contains(&total),
        "expected 100..1000000 routes"
    );
    ensure!(!file.try_exists()?, "expected an unused database path");
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let db = rib::Rib::open(&file)?;
    let mut result = runtime.block_on(db.run(move |conn| measure(conn, total)))?;
    drop(db);

    // Check persistence through the same production API regardless of schema.
    let start = Instant::now();
    let reader = rib::Rib::open(&file)?;
    let stored = runtime.block_on(reader.run(|conn| rib::count(conn, 1)))?;
    ensure!(stored == total as usize, "incorrect reopened RIB count");
    result["reopenCountMs"] = json!(milliseconds(start));

    // Check the physical rows independently of the production counters.
    // This verification is outside both the write and reopen timings.
    result["verifiedRows"] = runtime.block_on(reader.run(move |conn| {
        let actual: u32 = conn.query_row("SELECT count(*) FROM routes_1", [], |r| r.get(0))?;
        let (attributes, refs): (u32, u32) = conn.query_row(
            "SELECT count(*),coalesce(sum(refs),0) FROM attributes",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        ensure!(
            actual == total && attributes == 1 && refs == actual,
            "incorrect physical RIB or attribute counts"
        );
        ensure!(
            !conn.prepare("PRAGMA foreign_key_check")?.exists([])?,
            "orphaned route references"
        );
        let integrity: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        ensure!(integrity == "ok", "SQLite integrity check: {integrity}");
        // The workload inserts ascending /32s with no Add-Path header.
        // Verify every encoded NLRI against the independent input sequence.
        let matching: u32 = conn.query_row(
            "SELECT count(*) FROM routes_1
             WHERE id=printf('|0|10.%d.%d.%d/32',(seq-1)>>16,((seq-1)>>8)&255,(seq-1)&255)
               AND hex(nlri)=printf('200A%06X',seq-1)",
            [],
            |r| r.get(0),
        )?;
        ensure!(matching == total, "wrong stored keys or NLRI");
        Ok(json!(matching))
    }))?;
    drop(reader);
    result["fileBytes"] = json!(std::fs::metadata(file)?.len());
    println!("{result}");
    Ok(())
}
