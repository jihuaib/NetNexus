// node scripts/benchmarks/compare_bgp_write_baseline.js [--baseline=v2] measurement.json [comparison.json]
// Positive reductions mean less time or storage. No cross-machine threshold is implied.
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

const args = process.argv.slice(2);
const useV2 = args[0] === '--baseline=v2';
if (useV2) args.shift();
const name = useV2 ? 'bgp_write_1m_m4pro_20261220_v2.json' : 'bgp_write_1m_m4pro_20261220.json';
const baselinePath = path.join(__dirname, 'baselines', name);
const [input, output, extra] = args;
const usage =
    'Usage: node scripts/benchmarks/compare_bgp_write_baseline.js [--baseline=v2] measurement.json [comparison.json]';
if (input === '--help') {
    console.log(usage);
    console.log('Baseline: ' + baselinePath);
    process.exit(0);
}
assert.ok(input && !extra, usage);
const baselineBytes = fs.readFileSync(baselinePath);
const baseline = JSON.parse(baselineBytes);
const measurement = JSON.parse(fs.readFileSync(input, 'utf8'));
const kinds = ['electron', 'rust'];
const routes = baseline.fixture.routes;

// Historical reports use the paths recorded by the original driver. Select
// one layout for the entire report so a missing fingerprint cannot fall back.
const driverFile = 'scripts/benchmarks/bgp_write_benchmark.js';
const originalDriver = '9d01a83d529640953cd0d3946647ad787d75ac0132ff25aac5e4e31f8fa4b298';
const processDriver = '07ef39b8d341a048264d32ab3db089a3d404d1f823c079400689446a5764ebed';
const originalLayout = measurement.sourceSHA256[driverFile] === originalDriver;
function sourcePath(file) {
    if (originalLayout) return file;
    return file
        .replace('rust/crates/bgp/', 'rust/sub-process/bgp/')
        .replace('rust/crates/codec/', 'rust/shared/codec/');
}

const drivers = {
    [driverFile]: originalLayout ? originalDriver : processDriver,
    'rust/crates/bgp/examples/bgp_write.rs': 'b8320c78af207f576a8dffa7c1fc986fe03d18bd8786f20b161b7944b9d02a10',
    'scripts/benchmarks/bgp_route_scale_benchmark.js':
        baseline.sourceSHA256['scripts/benchmarks/bgp_route_scale_benchmark.js']
};
assert.deepEqual(measurement.fixture, baseline.fixture, 'requires the one-million-route IPv4 fixture');
assert.deepEqual(measurement.host, baseline.host, 'hardware or runtime mismatch');
assert.equal(measurement.profile, 'release');
assert.equal(measurement.pageSize, 25);
assert.equal(measurement.rounds.length, 3);
for (const [name, digest] of Object.entries(drivers)) {
    const file = sourcePath(name);
    assert.equal(measurement.sourceSHA256[file], digest, 'benchmark implementation changed: ' + file);
}
for (const name of Object.keys(baseline.sourceSHA256)) {
    const file = sourcePath(name);
    assert.match(measurement.sourceSHA256[file], /^[0-9a-f]{64}$/, 'missing source fingerprint: ' + file);
}
for (const [index, round] of measurement.rounds.entries()) {
    assert.deepEqual(round.order, index === 1 ? ['rust', 'electron'] : kinds);
    assert.equal(round.rust.batch, measurement.batch);
    assert.equal(round.rust.routeCount, routes);
    assert.equal(round.rust.verifiedRows, routes);
    assert.equal(round.rust.pageSize, measurement.pageSize);
}

function median(values) {
    assert.equal(values.length, 3);
    assert.ok(
        values.every(value => Number.isFinite(value) && value > 0),
        'missing or invalid measurement'
    );
    return [...values].sort((a, b) => a - b)[1];
}

function summarize(upsertMs, fileBytes) {
    const medianMs = median(upsertMs);
    return {
        upsertMs,
        medianMs,
        routesPerSecond: Math.round((routes * 1000) / medianMs),
        fileBytes,
        medianMiB: median(fileBytes) / 2 ** 20
    };
}

const candidate = {};
for (const kind of kinds) {
    const { batch, transactions, ...recorded } = baseline.results[kind];
    assert.equal(measurement.batch, batch);
    assert.equal(measurement.transactions, transactions);
    assert.deepEqual(summarize(recorded.upsertMs, recorded.fileBytes), recorded, 'inconsistent baseline ' + kind);
    const samples = measurement.rounds.map(round => round[kind]);
    candidate[kind] = summarize(
        samples.map(row => row.upsertMs),
        samples.map(row => row.fileBytes)
    );
}

function change(before, after) {
    return {
        durationReductionPercent: +(100 * (1 - after.medianMs / before.medianMs)).toFixed(2),
        throughputIncreasePercent: +(100 * (before.medianMs / after.medianMs - 1)).toFixed(2),
        sizeReductionPercent: +(100 * (1 - after.medianMiB / before.medianMiB)).toFixed(2)
    };
}

const comparison = {
    baselineSHA256: createHash('sha256').update(baselineBytes).digest('hex'),
    baseline,
    measurement,
    candidate,
    changes: {
        rustVsBaselineRust: change(baseline.results.rust, candidate.rust),
        electronVsBaselineElectron: change(baseline.results.electron, candidate.electron),
        rustVsSameRunElectron: change(candidate.electron, candidate.rust)
    }
};
if (output) fs.writeFileSync(output, JSON.stringify(comparison, null, 2) + '\n', { flag: 'wx' });
console.log(JSON.stringify({ baseline: baseline.results, candidate, changes: comparison.changes }, null, 2));
