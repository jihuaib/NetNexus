#!/usr/bin/env python3
"""Verify closed BMP v2 and per-source databases for a three-round million-prefix Rust run.

Usage: python3 scripts/benchmarks/audit_bmp_rust_ingest.py measured.json netnexus-bmp-rust-... audit.json
Only the destination JSON is created. All SQLite handles are immutable and read-only.
"""
import argparse
from collections import Counter
from contextlib import closing
from hashlib import sha256
import json
from pathlib import Path
import re
import sqlite3
import sys

LEGACY = "routes-v2.sqlite3"
SOURCE = re.compile(r"routes-v3\.clients/([0-9a-f]{64})\.sqlite3")
MARKERS = ("203.0.1.0/24", "203.0.2.0/24")
COUNT = 1_000_000


def check(ok, message):
    if not ok:
        raise ValueError(message)


def closed_snapshot(path):
    for suffix in ("-wal", "-journal"):
        aux = path.with_name(path.name + suffix)
        check(not aux.exists() or aux.stat().st_size == 0, f"unclosed SQLite sidecar {aux}")
    stat = path.stat()
    return stat.st_size, stat.st_mtime_ns, stat.st_ino


def verify_generations(db, total):
    scopes = {seq: (gen, active, stale) for seq, gen, active, stale in db.execute(
        "SELECT seq, generation, active, stale FROM scopes"
    )}
    stored_history = {(scope, gen): n for scope, gen, n in db.execute(
        "SELECT scope, generation, remaining FROM history"
    )}
    active = Counter()
    stale = Counter()
    history = {}
    for scope, generation, n in db.execute(
        "SELECT scope, generation, count(*) FROM routes GROUP BY scope, generation"
    ):
        current = scopes[scope][0]
        check(generation <= current, f"future generation {scope}/{generation}")
        if generation == current:
            active[scope] += n
        else:
            stale[scope] += n
            history[(scope, generation)] = n
    for scope, (_, a, s) in scopes.items():
        check((a, s) == (active[scope], stale[scope]), f"scope {scope} active/stale mismatch")
    check(history == stored_history, f"history.remaining mismatch {stored_history} vs {history}")
    check(sum(active.values()) == 0 and sum(stale.values()) == total, "post-stop state mismatch")
    return {
        "scopeGroups": len(scopes), "active": sum(active.values()), "stale": sum(stale.values()),
        "historyGroups": len(history), "historyRemaining": sum(history.values())
    }


def verify_refs(db, dictionary, fk, total):
    # Both parameters are constants from the caller. Compare complete key sets
    # as well as per-key counts, catching orphan and misdirected references.
    expected = dict(db.execute(f"SELECT {fk}, count(*) FROM routes GROUP BY {fk}"))
    actual = dict(db.execute(f"SELECT id, refs FROM {dictionary}"))
    for ident in expected.keys() | actual.keys():
        check(expected.get(ident) == actual.get(ident),
              f"{dictionary}.{ident} refs {actual.get(ident)} vs {expected.get(ident)}")
    check(sum(actual.values()) == total, f"{dictionary} total mismatch")
    return {"groups": len(actual), "refs": sum(actual.values())}


def verify_replay(db, offset, count):
    markers = {}
    for prefix in MARKERS:
        rows = db.execute("SELECT seen FROM routes WHERE prefix=?", (prefix,)).fetchall()
        check(len(rows) == 1, f"{prefix} marker count {len(rows)}")
        markers[prefix] = rows[0][0]
    first, last = markers.values()
    check(first < last, "marker timestamps out of order")
    found = bytearray(count)
    verified = 0
    earliest, latest = last, first
    for prefix, seen, raw in db.execute(
        "SELECT prefix, seen, nlri FROM routes WHERE prefix NOT IN (?,?)", MARKERS
    ):
        # A wire /24 has a length byte and three network bytes. The complete
        # bijection with the configured contiguous /24 range fits in 1 MiB.
        if len(raw) != 4 or raw[0] != 24:
            raise ValueError(f"invalid IPv4 /24 NLRI for {prefix}")
        _, a, b, c = raw
        index = ((a - 10) << 16) + (b << 8) + c - offset
        if not (0 <= index < count) or found[index] or prefix != f"{a}.{b}.{c}.0/24":
            raise ValueError(f"unexpected or duplicate business prefix {prefix}")
        if not first < seen <= last:
            raise ValueError(f"{prefix} seen {seen} outside ({first}, {last}]")
        found[index] = 1
        verified += 1
        if seen < earliest:
            earliest = seen
        if seen > latest:
            latest = seen
    check(verified == count and 0 not in found, "missing business prefixes")
    return {"markersMs": markers, "businessRows": verified, "verifiedReplays": verified,
            "minSeenMs": earliest, "maxSeenMs": latest}


def verify_one(root, report, clients):
    folder = f"{report['kind']}-{report['round']}"
    database = report["database"]
    # Never accept arbitrary paths from a measurement file.
    match = SOURCE.fullmatch(database)
    check(match or (database == LEGACY and clients == 1), "unknown database path")
    source = match.group(1) if match else None
    # The multi-client driver assigns the nth contiguous prefix block to
    # the client whose stable hash maps to writer n.
    writer = int(source[:8], 16) % clients if source else 0
    count = COUNT // clients
    expected = count + len(MARKERS)
    path = root / folder / "bmp" / database
    snapshot = closed_snapshot(path)
    check(report["fileBytes"] == snapshot[0], f"{folder} file size inconsistent with measurement")
    uri = path.resolve(strict=True).as_uri() + "?mode=ro&immutable=1"
    with closing(sqlite3.connect(uri, uri=True)) as db:
        db.execute("PRAGMA query_only=ON")
        db.execute("PRAGMA temp_store=MEMORY")
        db.execute("PRAGMA cache_size=-98304")
        integrity = db.execute("PRAGMA integrity_check").fetchall()
        check(integrity == [("ok",)], f"{folder} integrity_check {integrity[:5]}")
        violations = db.execute("PRAGMA foreign_key_check").fetchmany(5)
        check(not violations, f"{folder} foreign_key_check {violations}")
        total = db.execute("SELECT count(*) FROM routes").fetchone()[0]
        check(total == expected, f"{folder} expected {expected}, got {total}")
        if source:
            check(db.execute("SELECT src FROM clients").fetchall() == [(source,)], "wrong source")
            check(db.execute("SELECT src FROM identity").fetchall() == [(source,)], "wrong catalog entry")
        result = {
            "kind": report["kind"], "round": report["round"], "fileBytes": snapshot[0],
            "integrityCheck": "ok", "foreignKeyViolations": 0, "totalRows": total,
            **verify_generations(db, total), **verify_replay(db, writer * count, count),
            "attributes": verify_refs(db, "attributes", "attr", total),
            "annotations": verify_refs(db, "annotations", "meta", total)
        }
        if source:
            result.update(sourceId=source, writerIndex=writer)
    check(closed_snapshot(path) == snapshot, f"{folder} changed while reading")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("measurement", "root", "output"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    check(not args.output.exists(), "choose a new output filename")
    raw = args.measurement.read_bytes()
    report = json.loads(raw)
    check((report["routeCount"], report["rounds"]) == (COUNT, 3), "expected one million x 3 rounds")
    if "peer-1" in report["fixtures"]:
        groups = {f"peer-{n}": n for n in (1, 2, 4)}
    else:
        groups = {"peer": 1, "loc-rib": 1}
    check(set(report["fixtures"]) == set(groups), "unexpected workloads")
    files = report["closedFiles"]
    check(len(files) == 3 * sum(groups.values()), "missing or duplicate files")
    results = []
    for kind, clients in groups.items():
        for number in range(3):
            print("Checking", kind, number, file=sys.stderr, flush=True)
            trial = [r for r in files if (r["kind"], r["round"]) == (kind, number)]
            check(len(trial) == clients, f"{kind} round {number} file count mismatch")
            rows = [verify_one(args.root, item, clients) for item in trial]
            indices = sorted(r.get("writerIndex", 0) for r in rows)
            check(indices == list(range(clients)), f"{kind} round {number} writer mismatch")
            results.extend(rows)
    totals = {
        "databases": len(results),
        "totalRows": sum(r["totalRows"] for r in results),
        "verifiedReplays": sum(r["verifiedReplays"] for r in results),
        "markerRows": len(results) * len(MARKERS),
        "postStopStale": sum(r["stale"] for r in results),
        "attributeRefs": sum(r["attributes"]["refs"] for r in results),
        "annotationRefs": sum(r["annotations"]["refs"] for r in results)
    }
    audit = {
        "sqlite": sqlite3.sqlite_version,
        "measurementSHA256": sha256(raw).hexdigest(),
        "auditScriptSHA256": sha256(Path(__file__).read_bytes()).hexdigest(),
        "summary": totals,
        "results": results
    }
    with args.output.open("x", encoding="utf8") as out:
        json.dump(audit, out, indent=2)
        out.write("\n")
    print(json.dumps(totals))


if __name__ == "__main__":
    main()
