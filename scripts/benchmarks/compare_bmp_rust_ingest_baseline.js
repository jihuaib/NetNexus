// Compare a Rust run with both fixed histories. This never starts the server.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { createHash } = require('node:crypto');

const args = process.argv.slice(2);
const baseline = ['--baseline=v2', '--baseline=v3'].includes(args[0])
    ? args.shift().slice('--baseline='.length)
    : 'original';
const [input, output, extra] = args;
const usage =
    'Usage: node scripts/benchmarks/compare_bmp_rust_ingest_baseline.js [--baseline=v2|--baseline=v3] measurement.json [comparison.json]';
if (input === '--help') {
    console.log(usage);
    process.exit(0);
}
assert.ok(input && !input.startsWith('--') && !extra, usage);
const baselineSHA256 = {};
function load(name) {
    const bytes = fs.readFileSync(path.join(__dirname, 'baselines', name));
    baselineSHA256[name] = createHash('sha256').update(bytes).digest('hex');
    return JSON.parse(bytes);
}
const suffix = baseline === 'original' ? '' : '_' + baseline;
const rust = load('bmp_rust_ingest_1m_m4pro_20261220' + suffix + '.json');
const electron = load('bmp_repeated_ingest_1m_m4pro_20261003.json');
const candidate = JSON.parse(fs.readFileSync(input, 'utf8'));
const kinds = ['peer', 'loc-rib'];
const phases = ['first', 'repeat'];
const rounds = [0, 1, 2];

for (const key of ['routeCount', 'rounds', 'packetRoutes', 'attributeGroups', 'fixtures', 'analysisEnabled']) {
    assert.deepEqual(candidate[key], rust[key], 'different Rust workload: ' + key);
    assert.deepEqual(candidate[key], electron[key], 'different Electron workload: ' + key);
}
for (const key of ['system', 'effectiveConfig', 'backend', 'method']) {
    assert.deepEqual(candidate[key], rust[key], 'different Rust measurement conditions: ' + key);
}
const { versions, ...hardware } = electron.system;
assert.deepEqual(candidate.system, { ...hardware, clientRuntime: versions }, 'Electron client environment changed');
// Both pool drivers support per-source databases. Their fingerprint paths
// differ because the production packages moved into the process tree.
const v2Driver = 'efcf96af1ac2826b85a1fa975dcaefc0ceb36a6ef6ce7c14f661d655d50a3fe5';
const poolDriver = 'e84c4f0eca4095d167ce3ccf20236ca093fa685308c9780fda8256caf9c65e9b';
const processDriver = 'dc65f77466c25586f6851b37364099af4708158160684cdcea17e1862946b219';
const processLayout = candidate.measurementSha256 === processDriver;
const perSource = candidate.closedFiles.some(row => row.database !== 'routes-v2.sqlite3');
if (perSource || candidate.measurementSha256 !== v2Driver) {
    const expectedDriver = processLayout ? processDriver : poolDriver;
    assert.equal(candidate.measurementSha256, expectedDriver, 'Rust benchmark driver changed');
    assert.equal(candidate.sourceSHA256['scripts/benchmarks/bmp_rust_ingest_benchmark.js'], expectedDriver);
}
assert.match(candidate.binarySha256, /^[a-f0-9]{64}$/);
const bmpPath = processLayout ? 'rust/sub-process/bmp' : 'rust/crates/bmp';
const storagePath = processLayout ? 'rust/shared/route-storage' : 'rust/crates/route-storage';
for (const file of [
    'scripts/mockBmpClient.js',
    'rust/Cargo.lock',
    bmpPath + '/Cargo.toml',
    bmpPath + '/src/lib.rs',
    storagePath + '/Cargo.toml',
    storagePath + '/src/lib.rs'
])
    assert.match(candidate.sourceSHA256[file], /^[a-f0-9]{64}$/, 'missing source fingerprint: ' + file);
for (const report of [candidate, rust, electron]) {
    assert.equal(report.results.length, 12);
    assert.equal(report.summary.length, 4);
}
for (const report of [candidate, rust]) assert.equal(report.closedFiles.length, 6);

function median(values) {
    assert.equal(values.length, 3);
    assert.ok(
        values.every(n => Number.isFinite(n) && n > 0),
        'invalid sample'
    );
    return [...values].sort((a, b) => a - b)[1];
}

function samples(report, kind, phase) {
    const values = rounds.map(round => {
        const row = report.results.find(r => r.round === round && r.kind === kind && r.phase === phase);
        assert.ok(row, 'missing ' + kind + '/' + phase + ' round ' + round);
        assert.equal(row.routes, report.routeCount);
        assert.equal(row.fixtureBytes, report.fixtures[kind].bytes);
        assert.equal(row.persistedTotal, report.routeCount + (phase === 'first' ? 1 : 2));
        if (report === candidate) {
            assert.equal(row.marker, phase === 'first' ? '203.0.1.0' : '203.0.2.0');
            assert.ok(row.status.ready);
            assert.equal(row.status.writerWorkerCount, 1);
            for (const error of ['droppedUpdates', 'writeFailures', 'invalidFrames'])
                assert.equal(row.status[error], 0);
            assert.equal(row.samples.length, 3);
            if (perSource) {
                assert.match(row.sourceId, /^[a-f0-9]{64}$/);
                assert.equal(row.status.ingestWorkerCount, 1);
                assert.equal(row.status.activeClientCount, 1);
                assert.equal(row.status.clientDatabaseCount, 1);
                assert.equal(row.status.clientThreads[0].persistentSourceId, row.sourceId);
                const database = 'routes-v3.clients/' + row.sourceId + '.sqlite3';
                assert.equal(row.storage.database, database);
                assert.equal(report.closedFiles.find(r => r.round === round && r.kind === kind).database, database);
            }
        }
        return row.milliseconds;
    });
    const medianMs = median(values);
    const summary = report.summary.find(row => row.kind === kind && row.phase === phase);
    assert.equal(summary.medianMs, medianMs);
    assert.equal(summary.minMs, Math.min(...values));
    assert.equal(summary.maxMs, Math.max(...values));
    return medianMs;
}

function fileSizes(report, kind) {
    return rounds.map(round => {
        const row = report.closedFiles.find(r => r.kind === kind && r.round === round);
        assert.ok(row && Number.isSafeInteger(row.fileBytes) && row.fileBytes > 0, 'invalid closed database size');
        if (report === candidate && !perSource) assert.equal(row.database, 'routes-v2.sqlite3');
        return row.fileBytes;
    });
}
function reduction(before, after) {
    return +(100 * (1 - after / before)).toFixed(2);
}
const timing = [];
const storage = [];
for (const kind of kinds) {
    for (const phase of phases) {
        const rustMedianMs = samples(rust, kind, phase);
        const electronMedianMs = samples(electron, kind, phase);
        const candidateMedianMs = samples(candidate, kind, phase);
        timing.push({
            kind,
            phase,
            rustMedianMs,
            electronMedianMs,
            candidateMedianMs,
            routesPerSecond: Math.round((candidate.routeCount * 1000) / candidateMedianMs),
            durationReductionVsRustPercent: reduction(rustMedianMs, candidateMedianMs),
            durationReductionVsElectronPercent: reduction(electronMedianMs, candidateMedianMs)
        });
    }
    const rustBytes = fileSizes(rust, kind);
    const candidateBytes = fileSizes(candidate, kind);
    storage.push({
        kind,
        rustBytes,
        candidateBytes,
        rustMedianMiB: median(rustBytes) / 2 ** 20,
        candidateMedianMiB: median(candidateBytes) / 2 ** 20,
        sizeReductionVsRustPercent: reduction(median(rustBytes), median(candidateBytes))
    });
}
const comparison = {
    baselineSHA256,
    rustBaseline: baseline,
    rustCommit: rust.commit,
    electronLabel: electron.label,
    timing,
    storage,
    candidate
};
if (output) fs.writeFileSync(output, JSON.stringify(comparison, null, 2) + '\n', { flag: 'wx' });
console.log(JSON.stringify({ timing, storage }, null, 2));
