// node scripts/benchmarks/bgp_write_benchmark.js --output=/tmp/bgp-write.json
// Run the unchanged Electron benchmark and the Rust production RIB in fresh processes.
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const { createHash } = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const root = path.resolve(__dirname, '../..');
const electronScript = 'scripts/benchmarks/bgp_route_scale_benchmark.js';
const example = 'rust/sub-process/bgp/examples/bgp_write.rs';
const batch = 5000;
const pageSize = 25;
const args = process.argv.slice(2);
if (args.includes('--help')) {
    console.log('Usage: node scripts/benchmarks/bgp_write_benchmark.js [--output=FILE] [--routes=1000000] [--keep]');
    console.log(
        'Three rounds per implementation. Smaller runs are for smoke checks only. --keep retains the databases.'
    );
    process.exit(0);
}
for (const arg of args) assert.match(arg, /^(--routes=\d+|--output=.+|--keep)$/, 'unknown or incomplete option');
const routes = Number(args.find(arg => arg.startsWith('--routes='))?.slice(9) ?? 1000000);
const output = args.find(arg => arg.startsWith('--output='))?.slice(9);
assert.ok(Number.isInteger(routes) && routes >= 100 && routes <= 1000000, 'expected 100..1000000 routes');
if (output) assert.ok(!fs.existsSync(output), 'output already exists');

function run(command, argv, env = {}) {
    const child = spawnSync(command, argv, {
        cwd: root,
        encoding: 'utf8',
        env: { ...process.env, ...env },
        stdio: ['ignore', 'pipe', 'inherit'],
        maxBuffer: 16 * 1024 * 1024
    });
    if (child.error) throw child.error;
    assert.equal(child.status, 0, command + ' exited with ' + (child.signal || child.status));
    return child.stdout.trim();
}

function build() {
    const messages = run(process.execPath, [
        'scripts/run-rust.js',
        'cargo',
        'build',
        '--locked',
        '--release',
        '--manifest-path',
        'rust/Cargo.toml',
        '-p',
        'netnexus-bgp',
        '--example',
        'bgp_write',
        '--message-format=json-render-diagnostics'
    ]);
    // Cargo knows the actual target directory, target triple and executable suffix.
    const artifact = messages
        .split(/\r?\n/)
        .map(line => JSON.parse(line))
        .find(entry => entry.target?.name === 'bgp_write' && entry.executable);
    assert.ok(artifact, 'missing bgp_write executable');
    return artifact.executable;
}

function hostInfo(electron) {
    const bin = path.join(process.env.CARGO_HOME || path.join(os.homedir(), '.cargo'), 'bin');
    return {
        cpu: os.cpus()[0].model,
        memoryBytes: os.totalmem(),
        ...(process.platform === 'darwin'
            ? { macOS: run('sw_vers', ['-productVersion']) }
            : { platform: os.platform(), release: os.release() }),
        arch: os.arch(),
        node: process.version,
        electron: run(electron, ['-p', 'process.versions.electron'], { ELECTRON_RUN_AS_NODE: '1' }),
        rust: run('rustc', ['--version'], { PATH: [process.env.PATH, bin].join(path.delimiter) })
    };
}

function fingerprints() {
    const hashes = {};
    function collect(name) {
        const file = path.resolve(root, name);
        if (fs.statSync(file).isDirectory()) {
            for (const child of fs.readdirSync(file).sort()) collect(name + '/' + child);
        } else {
            hashes[name] = createHash('sha256').update(fs.readFileSync(file)).digest('hex');
        }
    }
    for (const name of [
        'scripts/benchmarks/bgp_write_benchmark.js',
        electronScript,
        'electron/worker/bgp/bgpRouteSqliteStore.js',
        'electron/worker/bgp/bgpRoute.js',
        example,
        'rust/Cargo.lock',
        'rust/sub-process/bgp/Cargo.toml',
        'rust/sub-process/bgp/src',
        'rust/shared/codec/bgp/src',
        'rust/shared/codec/wire/src'
    ])
        collect(name);
    return hashes;
}

function electronSample(binary, temp) {
    const stdout = run(binary, [electronScript, '--routes=' + routes, '--pageSize=' + pageSize, '--keep'], {
        ELECTRON_RUN_AS_NODE: '1',
        TMPDIR: temp,
        TMP: temp,
        TEMP: temp
    });
    const header = stdout.match(/^BGP SQLite scale benchmark: routes=(\d+), batch=(\d+), db=(.+)$/m);
    assert.ok(header, 'missing Electron benchmark header');
    assert.equal(Number(header[1]), routes);
    assert.equal(Number(header[2]), batch);
    function ms(label) {
        const match = stdout.match(new RegExp('^' + label + ': ([0-9.]+) ms$', 'm'));
        assert.ok(match, 'missing Electron metric ' + label);
        return Number(match[1]);
    }
    return {
        upsertMs: ms('batched SQLite upsert'),
        firstMs: ms('first page'),
        middleMs: ms('middle page'),
        lastMs: ms('last page'),
        detailMs: ms('route detail'),
        reopenCountMs: ms('read-only reopen and count'),
        // The existing Electron log reports main + WAL before close.
        fileBytes: fs.statSync(header[3]).size
    };
}

function rustSample(binary, file) {
    const sample = JSON.parse(run(binary, [file, String(routes)]));
    assert.equal(sample.routeCount, routes);
    assert.equal(sample.verifiedRows, routes);
    assert.equal(sample.batch, batch);
    assert.equal(sample.pageSize, pageSize);
    assert.equal(sample.fileBytes, fs.statSync(file).size);
    return sample;
}

function main() {
    const sourceSHA256 = fingerprints();
    const electron = require('electron');
    const host = hostInfo(electron);
    const rust = build();
    const end = routes - 1;
    const report = {
        commit: run('git', ['rev-parse', 'HEAD']),
        startedAt: new Date().toISOString(),
        modifiedSources: Boolean(run('git', ['status', '--porcelain', '--', ...Object.keys(sourceSHA256)])),
        sourceSHA256,
        host,
        fixture: {
            routes,
            start: '10.0.0.0',
            end: [10, end >>> 16, (end >>> 8) & 255, end & 255].join('.'),
            prefixLength: 32,
            rd: '0:0',
            pathId: 0,
            origin: 'IGP',
            asPath: '65000 65001',
            localPref: 100,
            med: 0,
            nextHop: '192.0.2.1',
            attributeSets: 1
        },
        profile: 'release',
        batch,
        transactions: Math.ceil(routes / batch),
        pageSize,
        rounds: []
    };
    const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'netnexus-bgp-write-'));
    console.error('Working directory: ' + temp);
    try {
        for (let index = 1; index <= 3; index++) {
            const order = index === 2 ? ['rust', 'electron'] : ['electron', 'rust'];
            const round = { order };
            for (const kind of order) {
                round[kind] =
                    kind === 'rust'
                        ? rustSample(rust, path.join(temp, 'rust-' + index + '.sqlite'))
                        : electronSample(electron, temp);
                console.error('Round %d %s: %s ms', index, kind, round[kind].upsertMs);
            }
            report.rounds.push(round);
        }
        assert.deepEqual(fingerprints(), sourceSHA256, 'source files changed during measurement');
        const json = JSON.stringify(report, null, 2) + '\n';
        if (output) fs.writeFileSync(output, json, { flag: 'wx' });
        else process.stdout.write(json);
    } finally {
        if (!args.includes('--keep')) fs.rmSync(temp, { recursive: true, force: true });
    }
}

main();
