'use strict';
// Replays the same UPDATE fixture as bmp_repeated_ingest_benchmark.js against
// a prebuilt Rust server. Electron is only the Node runtime of the TCP client.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const http = require('node:http');
const crypto = require('node:crypto');
const { spawn, spawnSync, execFileSync } = require('node:child_process');
const { once } = require('node:events');
const { performance } = require('node:perf_hooks');
const { setTimeout: sleep } = require('node:timers/promises');

const entry = require.main.filename;
const args = process.argv.slice(2);
if (args.includes('--help')) {
    console.log(
        'Usage: node scripts/benchmarks/' +
            path.basename(entry) +
            ' --output=FILE [--server=PATH] [--routes=1000000] [--rounds=3] [--keep]'
    );
    process.exit(0);
}
for (const arg of args) assert.match(arg, /^(--(output|server)=.+|--(routes|rounds)=\d+|--keep)$/, 'invalid option');
const option = name => args.find(arg => arg.startsWith('--' + name + '='))?.slice(name.length + 3);
assert.ok(option('output'), '--output=FILE is required');
const destination = path.resolve(option('output'));
assert.ok(!fs.existsSync(destination), 'output file already exists');
const src = path.resolve(__dirname, '../..');
const executable = process.platform === 'win32' ? 'netnexus-server.exe' : 'netnexus-server';
const binary = path.resolve(option('server') || path.join(src, 'rust', 'target', 'release', executable));
fs.accessSync(binary, fs.constants.X_OK);
if (!process.versions.electron) {
    const child = spawnSync(require('electron'), [entry, ...args], {
        stdio: 'inherit',
        env: { ...process.env, ELECTRON_RUN_AS_NODE: '1' }
    });
    if (child.error) throw child.error;
    process.exit(child.status ?? 1);
}

const B = require('../../electron/const/bmpConst');
const { builders } = require('../mockBmpClient');
const base = require('./baselines/bmp_repeated_ingest_1m_m4pro_20261003.json');
const routes = Number(option('routes') ?? base.routeCount);
const rounds = Number(option('rounds') ?? base.rounds);
const { packetRoutes, attributeGroups } = base;
assert.ok(Number.isInteger(routes) && routes > 0 && routes <= 1e7);
assert.ok(Number.isSafeInteger(rounds) && rounds > 0);
const output = fs.mkdtempSync(path.join(os.tmpdir(), 'netnexus-bmp-rust-'));
console.log('Working directory:', output);
const sha = bytes => crypto.createHash('sha256').update(bytes).digest('hex');
const peer = { peerAddress: '192.0.2.2', peerAs: 65000, routerId: '192.0.2.1', timestamp: 1700000000 };
const loc = { flags: B.BMP_LOC_RIB_FLAGS.FILTERED, peerType: B.BMP_PEER_TYPE.LOCAL_RIB, timestamp: 1700000000 };
function prefix(i) {
    return [10 + Math.floor(i / 65536), (i >>> 8) & 255, i & 255, 0].join('.');
}
function attrs(i) {
    const g = Math.floor(i / packetRoutes) % attributeGroups;
    return {
        nextHop: '192.0.2.' + (g + 1),
        asns: [65000, 65100, 65200 + g],
        localPref: 100 + g,
        communities: ['65000:' + g]
    };
}
function monitoringMessage(kind, update) {
    return builders.routeMonitoringMessage(
        kind === 'peer' ? peer : loc,
        update,
        kind === 'peer' ? {} : { vrfName: 'global' }
    );
}
function build(kind, offset, count) {
    const messages = [];
    for (let i = offset; i < offset + count; i += packetRoutes) {
        const prefixes = Array.from({ length: Math.min(offset + count - i, packetRoutes) }, (_, n) => prefix(i + n));
        messages.push(monitoringMessage(kind, builders.ipv4Update(prefixes, attrs(i))));
    }
    return Buffer.concat(messages);
}
async function unusedPort() {
    const server = net.createServer().listen(0, '127.0.0.1');
    await once(server, 'listening');
    const p = server.address().port;
    server.close();
    await once(server, 'close');
    return p;
}
function client(origin, maxSockets) {
    let token;
    const agent = new http.Agent({ keepAlive: true, maxSockets });
    const request = (p, method = 'GET', body, revision) =>
        new Promise((resolve, reject) => {
            const headers = { Origin: origin };
            if (token) headers.Authorization = 'Bearer ' + token;
            if (body) headers['Content-Type'] = 'application/json';
            if (revision != null) headers['If-Match'] = String(revision);
            const r = http.request(origin + '/api/v2/' + p, { agent, method, headers, timeout: 120000 }, res => {
                let s = '';
                res.setEncoding('utf8');
                res.on('data', c => (s += c));
                res.on('end', () => {
                    try {
                        const doc = JSON.parse(s);
                        if (res.statusCode !== 200 || doc.status !== 'success')
                            throw Error(p + ' ' + res.statusCode + ' ' + doc.msg);
                        if (p === 'session') token = doc.data.token;
                        resolve(doc.data);
                    } catch (e) {
                        reject(e);
                    }
                });
            });
            r.on('timeout', () => r.destroy(Error('timeout: ' + p)));
            r.on('error', reject);
            r.end(body ? JSON.stringify(body) : undefined);
        });
    return { request, close: () => agent.destroy() };
}
async function until(fn, test, what) {
    const end = performance.now() + 1200000;
    let tries = 0;
    let maxMs = 0;
    for (;;) {
        const start = performance.now();
        const value = await fn();
        const elapsed = performance.now() - start;
        ++tries;
        maxMs = Math.max(maxMs, elapsed);
        if (test(value)) return { value, tries, maxMs };
        if (performance.now() > end) throw Error(what + ' timed out');
        await sleep(25);
    }
}
function footprint(dir, sourceId) {
    assert.match(sourceId, /^[0-9a-f]{64}$/);
    const database = fs.existsSync(path.join(dir, 'bmp', 'routes-v2.sqlite3'))
        ? 'routes-v2.sqlite3'
        : 'routes-v3.clients/' + sourceId + '.sqlite3';
    const sz = {};
    for (const suffix of ['', '-wal', '-shm']) {
        const file = path.join(dir, 'bmp', database + suffix);
        sz[suffix.slice(1) || 'main'] = fs.existsSync(file) ? fs.statSync(file).size : 0;
    }
    assert.ok(sz.main > 0, 'missing bmp/' + database + ', check the selected Rust server build');
    return { database, ...sz, total: sz.main + sz.wal + sz.shm };
}
const write = (s, b) => new Promise((resolve, reject) => s.write(b, e => (e ? reject(e) : resolve())));
function source(req, sourceId, kind, offset, count) {
    const query = { sourceId, scopeKind: kind, routeState: 'all', pageSize: 1 };
    const read = extra => req('bmp/routes/query', 'POST', { ...query, ...extra });
    const sampleAt = ip => read({ legacyRouteKey: '0|0:0|' + ip + '|24' });
    const previous = new Map();
    async function check(n, fence) {
        const actual = await read({});
        assert.equal(actual.total, count + n + 1);
        assert.equal(fence.value.list[0].routeState, B.BMP_ROUTE_STATE.ACTIVE);
        const samples = [];
        for (const i of [offset, offset + Math.floor(count / 2), offset + count - 1]) {
            const subset = await sampleAt(prefix(i));
            assert.equal(subset.total, 1);
            const row = subset.list[0];
            assert.equal(row.ip, prefix(i));
            assert.equal(row.sourceId, sourceId);
            assert.equal(row.nextHop, attrs(i).nextHop);
            assert.equal(row.localPref, attrs(i).localPref);
            assert.equal(row.routeState, B.BMP_ROUTE_STATE.ACTIVE);
            assert.equal(row.scopeKind, kind);
            assert.ok(Number.isFinite(Date.parse(row.lastSeenAt)));
            assert.match(row.routeId, /^[1-9][0-9]*$/);
            if (n === 1) {
                const old = previous.get(i);
                assert.equal(row.routeId, old.routeId);
                assert.ok(Date.parse(row.lastSeenAt) > Date.parse(old.lastSeenAt));
                if (row.firstSeenAt !== undefined) assert.equal(row.firstSeenAt, old.firstSeenAt);
            }
            previous.set(i, row);
            samples.push({
                index: i,
                ip: row.ip,
                routeId: row.routeId,
                nextHop: row.nextHop,
                localPref: row.localPref,
                routeState: row.routeState,
                lastSeenAt: row.lastSeenAt,
                firstSeenAt: row.firstSeenAt ?? null
            });
        }

        return {
            sourceId,
            persistedTotal: actual.total,
            samples,
            polls: fence.tries,
            maxPollMs: +fence.maxMs.toFixed(3)
        };
    }
    return { sampleAt, check };
}

async function measure({ kind, label, names }, round, slices, report, verify) {
    const count = names.length;
    const dir = path.join(output, label + '-' + round);
    fs.mkdirSync(dir);
    const port = await unusedPort();
    const child = spawn(binary, ['--data-dir', dir, '--listen', '127.0.0.1:0', '--syslog-loopback'], {
        stdio: ['ignore', 'pipe', 'inherit']
    });
    const exited = once(child, 'exit');
    const sockets = [];
    let api, sourceIds;
    try {
        const [line] = await Promise.race([
            once(child.stdout, 'data'),
            exited.then(([code]) => {
                throw Error('Rust server exited before listening: ' + code);
            })
        ]);
        const origin = line.toString().match(/http:\/\/127\.0\.0\.1:\d+/)[0];
        api = client(origin, count);
        const { request: req } = api;
        await req('session', 'POST', { code: fs.readFileSync(path.join(dir, 'access-token'), 'utf8').trim() });
        const conf = await req('bmp/config');
        const { revision } = await req(
            'bmp/config',
            'PUT',
            { port, threadCount: count, authType: 'none' },
            conf.revision
        );
        await req('bmp/runtime', 'PUT', { revision, running: true });
        const { config } = await req('bmp/runtime');

        assert.equal(config.threadCount, count);
        const effective = { ...config, port: 'ephemeral' };
        if (verify) {
            if (report.effectiveConfig[label]) assert.deepEqual(effective, report.effectiveConfig[label]);
            report.effectiveConfig[label] = effective;
        } else {
            if (report.effectiveConfig) assert.deepEqual(effective, report.effectiveConfig);
            report.effectiveConfig = effective;
        }
        for (const name of names) {
            const sock = net.createConnection({ host: '127.0.0.1', port });
            sockets.push(sock);
            sock.on('error', () => {});
            await once(sock, 'connect');
            sock.setNoDelay(true);
            await write(
                sock,
                Buffer.concat([
                    builders.initiationMessage({ sysName: name }),
                    builders.bmpMessage(
                        B.BMP_MSG_TYPE.PEER_UP_NOTIFICATION,
                        kind === 'peer' ? builders.peerUpPayload(peer) : builders.locRibPeerUpPayload()
                    )
                ])
            );
        }
        const { value: clients } = await until(
            () => req('bmp/clients'),
            arr => names.every(name => arr.some(c => c.sysName === name && c.isOnline)),
            'init'
        );
        sourceIds = names.map(name => clients.find(c => c.sysName === name).persistentSourceId);
        assert.equal(new Set(sourceIds).size, count);
        const readers = sourceIds.map((id, i) => {
            footprint(dir, id);
            return source(req, id, kind, (i * routes) / count, routes / count);
        });
        if (verify) verify(await req('bmp/persistence'), sourceIds);
        for (const [n, phase] of ['first', 'repeat'].entries()) {
            const mark = '203.0.' + (n + 1) + '.0';
            const frames = slices.map(bytes =>
                Buffer.concat([
                    bytes,
                    monitoringMessage(kind, builders.endOfRibUpdate()),
                    monitoringMessage(kind, builders.ipv4Update([mark]))
                ])
            );
            const start = performance.now();
            await Promise.all(sockets.map((sock, i) => write(sock, frames[i])));
            const fences = await Promise.all(
                readers.map(reader =>
                    until(
                        () => reader.sampleAt(mark),
                        x => x.total === 1,
                        'commit marker ' + mark
                    )
                )
            );
            const elapsed = performance.now() - start;
            const results = await Promise.all(readers.map((reader, i) => reader.check(n, fences[i])));
            const persistedTotal = results.reduce((sum, item) => sum + item.persistedTotal, 0);
            const status = await req('bmp/persistence');
            assert.equal(status.ready, true);
            assert.equal(status.writerWorkerCount, count);
            for (const f of ['droppedUpdates', 'invalidFrames', 'writeFailures']) assert.equal(status[f], 0);
            const files = sourceIds.map(id => footprint(dir, id));
            if (files[0].database.startsWith('routes-v3.clients/')) {
                assert.equal(status.ingestWorkerCount, count);
                assert.equal(status.activeClientCount, count);
                assert.equal(status.clientDatabaseCount, count);
            }
            if (verify) {
                verify(status, sourceIds);
                const all = await req('bmp/routes/query', 'POST', {
                    scopeKind: kind,
                    routeState: 'active',
                    pageSize: 1
                });
                assert.equal(all.total, persistedTotal);
                assert.equal(persistedTotal, routes + (n + 1) * count);
                assert.equal(new Set(files.map(f => f.database)).size, count);
            }
            const result = {
                round,
                kind: label,
                phase,
                routes,
                milliseconds: +elapsed.toFixed(3),
                routesPerSecond: Math.round((routes * 1000) / elapsed),
                persistedTotal,
                marker: mark,
                fixtureBytes: report.fixtures[label].bytes,
                sampleLastSeenAt: results[0].samples[0].lastSeenAt,
                storage: verify ? { files, total: files.reduce((sum, f) => sum + f.total, 0) } : files[0],
                ...(verify
                    ? { threadCount: count, clients: results }
                    : { sourceId: sourceIds[0], samples: results[0].samples }),
                polls: results.reduce((sum, item) => sum + item.polls, 0),
                maxPollMs: Math.max(...results.map(item => item.maxPollMs)),
                status
            };
            report.results.push(result);
            fs.writeFileSync(path.join(output, 'partial.json'), JSON.stringify(report, null, 2));
            console.log(
                new Date().toISOString(),
                label,
                round + 1,
                phase,
                result.milliseconds,
                result.routesPerSecond,
                result.persistedTotal,
                result.storage.total,
                result.polls,
                result.maxPollMs
            );
        }
        await req('bmp/runtime', 'PUT', { running: false, revision });
    } finally {
        for (const sock of sockets) sock.destroy();
        api?.close();
        if (child.exitCode === null) child.kill('SIGTERM');
        const [exit] = await exited;
        fs.rmSync(path.join(dir, 'access-token'), { force: true });
        assert.equal(exit, 0, 'server did not exit cleanly');
    }
    for (const id of sourceIds) {
        const closed = footprint(dir, id);
        assert.equal(closed.wal, 0, 'non-empty WAL after shutdown');
        report.closedFiles.push({ kind: label, round, database: closed.database, fileBytes: closed.main });
    }
}

function fingerprints() {
    const hashes = {};
    function collect(file) {
        const absolute = path.join(src, file);
        if (fs.statSync(absolute).isDirectory()) {
            for (const name of fs.readdirSync(absolute).sort()) collect(file + '/' + name);
        } else hashes[file] = sha(fs.readFileSync(absolute));
    }
    for (const file of [
        'scripts/benchmarks/bmp_rust_ingest_benchmark.js',
        'scripts/mockBmpClient.js',
        'electron/const/bmpConst.js',
        'rust/Cargo.toml',
        'rust/Cargo.lock',
        'rust/sub-process/bmp/Cargo.toml',
        'rust/sub-process/bmp/src',
        'rust/shared/route-storage/Cargo.toml',
        'rust/shared/route-storage/src',
        'rust/shared/codec/bmp/src',
        'rust/shared/codec/bgp/src',
        'rust/shared/codec/wire/src'
    ])
        collect(file);
    return hashes;
}

async function main({ cases, method, verify }) {
    const report = {
        backend: 'netnexus-server --release',
        commit: execFileSync('git', ['rev-parse', 'HEAD'], { encoding: 'utf8', cwd: src }).trim(),
        binarySha256: sha(fs.readFileSync(binary)),
        measurementSha256: sha(fs.readFileSync(entry)),
        routeCount: routes,
        rounds,
        packetRoutes,
        attributeGroups,
        analysisEnabled: false,
        startedAt: new Date().toISOString(),
        system: {
            platform: process.platform,
            arch: process.arch,
            cpu: os.cpus()[0].model,
            clientRuntime: process.versions
        },
        method,
        ...(verify ? { effectiveConfig: {} } : {}),
        fixtures: {},
        results: [],
        summary: [],
        closedFiles: [],
        sourceSHA256: fingerprints()
    };
    const inputs = {};
    for (const { label, kind, names } of cases) {
        const count = routes / names.length;
        if (verify) assert.equal(count % packetRoutes, 0, '--routes must be a multiple of 4 × packetRoutes');
        inputs[label] = names.map((_, i) => build(kind, i * count, count));
        const combined = Buffer.concat(inputs[label]);
        report.fixtures[label] = { bytes: combined.length, sha256: sha(combined) };
        if (routes === base.routeCount) assert.deepEqual(report.fixtures[label], base.fixtures[kind]);
    }
    console.log('Fixtures', JSON.stringify(report.fixtures));
    for (let r = 0; r < rounds; r++) {
        const start = r % cases.length;
        for (const trial of [...cases.slice(start), ...cases.slice(0, start)])
            await measure(trial, r, inputs[trial.label], report, verify);
    }
    for (const { label: kind } of cases)
        for (const phase of ['first', 'repeat']) {
            const v = report.results
                .filter(o => o.kind === kind && o.phase === phase)
                .map(o => o.milliseconds)
                .sort((x, y) => x - y);
            const m = Math.floor(v.length / 2),
                medianMs = v.length % 2 ? v[m] : (v[m - 1] + v[m]) / 2;
            report.summary.push({
                kind,
                phase,
                medianMs,
                minMs: v[0],
                maxMs: v.at(-1),
                routesPerSecond: Math.round((routes * 1000) / medianMs)
            });
        }
    report.finishedAt = new Date().toISOString();
    assert.deepEqual(fingerprints(), report.sourceSHA256, 'benchmark sources changed during measurement');
    assert.equal(sha(fs.readFileSync(binary)), report.binarySha256, 'server executable changed during measurement');
    assert.equal(sha(fs.readFileSync(entry)), report.measurementSha256, 'benchmark script changed during measurement');
    fs.writeFileSync(destination, JSON.stringify(report, null, 2) + '\n', { flag: 'wx' });
    console.log('DONE', JSON.stringify(report.summary));
}
function run(plan) {
    main(plan)
        .catch(e => {
            console.error(e.stack);
            process.exitCode = 1;
        })
        .finally(() => {
            if (!args.includes('--keep')) fs.rmSync(output, { recursive: true, force: true });
        });
}
if (require.main === module) {
    run({
        cases: ['peer', 'loc-rib'].map(kind => ({ kind, label: kind, names: ['repeated-benchmark-' + kind] })),
        method: 'Loopback TCP until distinct committed marker via /bmp/routes/query every 25ms. Fresh Rust process + DB per kind/round. 1 decoder, 1 writer. Rust native transaction/flush policy.'
    });
} else {
    module.exports = { run };
}
