// Run with Node 16 after building netnexus-server. Requires the fixed loopback CLI port 3788.
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const fs = require('node:fs/promises');
const http = require('node:http');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { createInterface } = require('node:readline');
const { setTimeout: delay } = require('node:timers/promises');
const { builders } = require('../../mockBmpClient');
const { BMP_MSG_TYPE, BMP_PEER_TYPE, BMP_LOC_RIB_FLAGS, BMP_STATS_TYPE } = require('../../../electron/const/bmpConst');

const host = '127.0.0.1';
const executable = process.platform === 'win32' ? 'netnexus-server.exe' : 'netnexus-server';
const binary = process.env.NETNEXUS_SERVER_BIN || path.resolve(__dirname, '../../../rust/target/debug', executable);
const cliPort = 3788;
const sysName = 'check-external-access';
const prefixes = Array.from({ length: 30 }, (_, i) => '10.44.' + i + '.0');

async function freePort(port = 0) {
    const server = net.createServer();
    server.listen(port, host);
    try {
        await once(server, 'listening');
    } catch (error) {
        if (port === cliPort && error.code === 'EADDRINUSE') {
            throw new Error('CLI port 3788 is in use. Run this check when it is free.');
        }
        throw error;
    }
    const selected = server.address().port;
    server.close();
    await once(server, 'close');
    return selected;
}

async function originOf(child) {
    const lines = createInterface({ input: child.stdout });
    const [line] = await Promise.race([
        once(lines, 'line', { signal: AbortSignal.timeout(15000) }),
        once(child, 'exit').then(([code]) => {
            throw new Error('Server exited during startup with code ' + code);
        })
    ]);
    assert.match(line, /^Listening on http:\/\/127\.0\.0\.1:\d+$/);
    return line.slice('Listening on '.length);
}

async function request(origin, endpoint, method, body, token, revision, expected = 200) {
    const headers = { Origin: origin, 'Content-Type': 'application/json' };
    if (token) headers.Authorization = 'Bearer ' + token;
    if (revision !== undefined) headers['If-Match'] = String(revision);
    const req = http.request(new URL(endpoint, origin), { method, headers, signal: AbortSignal.timeout(12000) });
    const pending = once(req, 'response');
    req.end(JSON.stringify(body));
    const [response] = await pending;
    response.setEncoding('utf8');
    let raw = '';
    for await (const chunk of response) raw += chunk;
    const result = JSON.parse(raw);
    assert.equal(response.statusCode, expected, endpoint + ' ' + result.msg);
    if (expected !== 200) {
        assert.equal(result.status, 'error');
        return result.code;
    }
    assert.equal(result.status, 'success', endpoint + ' ' + result.msg);
    return result.data;
}

function mockMessages() {
    const peer = { peerAddress: '192.0.2.2', peerAs: 65000 };
    const local = { peerType: BMP_PEER_TYPE.LOCAL_RIB, flags: BMP_LOC_RIB_FLAGS.FILTERED };
    const messages = [builders.initiationMessage({ sysName })];
    function announce(scope, up, ips, type) {
        messages.push(
            builders.bmpMessage(BMP_MSG_TYPE.PEER_UP_NOTIFICATION, up),
            builders.routeMonitoringMessage(scope, builders.ipv4Update(ips)),
            builders.routeMonitoringMessage(scope, builders.endOfRibUpdate()),
            builders.statisticsReportMessage(scope, [{ type, value: ips.length }])
        );
    }
    announce(peer, builders.peerUpPayload(peer), prefixes, BMP_STATS_TYPE.NUM_PRE_POLICY_ADJ_RIB_IN);
    announce(local, builders.locRibPeerUpPayload(), ['198.51.100.0'], BMP_STATS_TYPE.NUM_LOC_RIB);
    return Buffer.concat(messages);
}

async function waitFor(description, read, ready) {
    const deadline = Date.now() + 10000;
    do {
        const value = await read();
        if (ready(value)) return value;
        await delay(50);
    } while (Date.now() < deadline);
    throw new Error('Timed out waiting for ' + description);
}

async function verifyHttp(api) {
    assert.equal((await api('status')).running, true);
    const client = await waitFor(
        'BMP client',
        async () => (await api('clients')).find(row => row.sysName === sysName),
        Boolean
    );
    async function first(name, ready) {
        return waitFor(
            name,
            async () => (await api(name, { client }))[0],
            row => row && ready(row)
        );
    }
    const session = await first('sessions', row => row.routeSummary.active === prefixes.length);
    const instance = await first('instances', row => row.routeSummary.active === 1);
    assert.equal(session.sessionIp, '192.0.2.2');
    assert.equal(instance.addrFamilyType, 1);

    async function routes(name, selector, ips) {
        const input = { client, ...selector };
        const page = await api(name, { ...input, pageSize: 32 });
        assert.equal(page.total, ips.length);
        assert.deepEqual(page.list.map(row => row.ip).sort(), [...ips].sort());
        const routeKey = page.list[0].routeKey;
        assert.ok(routeKey);
        const detail = await api(name + '/detail', { ...input, routeKey });
        assert.equal(detail.routeKey, routeKey);
        assert.equal(detail.ip, page.list[0].ip);
        assert.equal(detail.mask, 24);
        assert.equal(detail.routeState, 'active');
        assert.equal(detail.nextHop, '192.0.2.254');
        assert.equal(detail.localPref, 100);
        return { keys: page.list.map(row => row.routeKey), detail };
    }
    const peer = await routes('routes', { session, af: 1, ribType: 1 }, prefixes);
    const local = await routes('instances/routes', { instance }, ['198.51.100.0']);
    const stats = {};
    for (const [name, count] of [
        ['session', prefixes.length],
        ['instance', 1]
    ]) {
        const row = await first('statistics/' + name, row => row.statistics.length);
        assert.equal(Number(row.statistics[0].value), count);
        stats[name] = row.statistics;
    }
    return { peer, local, stats };
}

async function verifyPersistence(api, { peer, local }) {
    const expected = [...peer.keys, ...local.keys].sort();
    await waitFor(
        'BMP persistence',
        () => api('persistence/status'),
        status => status.ready && status.currentRoutes === expected.length
    );
    const routes = await api('persistence/routes', { routeState: 'all', pageSize: 32, includeTotal: true });
    assert.equal(routes.total, expected.length);
    assert.deepEqual(routes.list.map(row => row.routeKey).sort(), expected);
    const filter = { routeState: 'all', pageSize: 20, includeTotal: false };
    const first = await api('persistence/routes', filter);
    assert.ok(first.hasMore && first.nextCursor);
    const last = await api('persistence/routes', { ...filter, cursor: first.nextCursor });
    assert.equal(last.hasMore, false);
    assert.deepEqual([...first.list, ...last.list].map(row => row.routeKey).sort(), expected);
}

async function verifyCli({ peer, local, stats }) {
    const prompt = '<NetNexus> ';
    const socket = net.createConnection({ host, port: cliPort });
    socket.setEncoding('utf8');
    socket.setTimeout(10000, () => socket.destroy(new Error('Timed out waiting for CLI output')));
    const stream = socket[Symbol.asyncIterator]();
    async function readUntil(marker) {
        let text = '';
        while (!text.endsWith(marker)) {
            const { done, value } = await stream.next();
            assert.ok(!done, 'CLI closed before ' + marker);
            text += value;
        }
        return text.slice(0, -marker.length);
    }
    async function command(input, marker = prompt) {
        socket.write('show bmp ' + input + '\r');
        const text = await readUntil(marker);
        assert.doesNotMatch(text, /Error:/);
        return text.slice(text.indexOf('\r\n') + 2).trim();
    }
    async function idFor(input, expected) {
        const text = await command(input);
        if (expected) assert.ok(text.includes(expected), text);
        const match = /^(\d+)\s/m.exec(text);
        assert.ok(match, text);
        return match[1];
    }

    try {
        await once(socket, 'connect');
        assert.match(await readUntil(prompt), /Welcome to NetNexus CLI/);
        assert.match(await command('status'), /BMP running: true/);
        const client = 'client-id ' + (await idFor('client', sysName));
        const session = 'session-id ' + (await idFor('session ' + client, '192.0.2.2'));
        const instance = 'instance-id ' + (await idFor('instance ' + client));
        for (const name of ['session', 'instance']) {
            const list = 'statistic ' + name + ' ' + client;
            const id = await idFor(list);
            const report = JSON.parse(await command(list + ' report-id ' + id + ' verbose'));
            assert.deepEqual(report.statistics, stats[name]);
        }
        const peerRoutes = 'route ' + client + ' ' + session + ' af ipv4-unc rib pre-adj-rib-in';
        const localRoutes = 'route ' + client + ' ' + instance;
        const first = await command(peerRoutes, '--More-- 25/30 (Space/Enter: next, q: quit)');
        socket.write(' ');
        const second = await readUntil(prompt);
        assert.match(second, /Page: 2, PageSize: 25, Total: 30, Displayed: 30/);
        peer.keys.forEach((key, i) => assert.ok((i < 25 ? first : second).includes(key), key));
        for (const [input, route] of [
            [peerRoutes, peer],
            [localRoutes, local]
        ]) {
            const detail = JSON.parse(await command(input + ' route-key ' + route.detail.routeKey + ' verbose'));
            assert.deepEqual(detail, route.detail);
        }
    } finally {
        socket.destroy();
    }
}

async function run() {
    await freePort(cliPort);
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'netnexus-external-access-'));
    const server = spawn(binary, ['--listen', host + ':0', '--data-dir', dir], {
        stdio: ['ignore', 'pipe', 'inherit']
    });
    let bmp;
    try {
        const origin = await originOf(server);
        const code = (await fs.readFile(path.join(dir, 'access-token'), 'utf8')).trim();
        const { token } = await request(origin, '/api/v2/session', 'POST', { code });
        const manage = (resource, body, rev) =>
            request(origin, '/api/v2/' + resource, body ? 'PUT' : 'GET', body, token, rev);
        const bmpConfig = { port: await freePort(), threadCount: 1, bmpV4TlvDraft: 20, authType: 'none' };
        await manage('bmp/config', bmpConfig, (await manage('bmp/config')).revision);
        const changeBmp = async running =>
            manage('bmp/runtime', { running, revision: (await manage('bmp/config')).revision });
        assert.equal((await changeBmp(true)).running, true);
        const port = await freePort();
        const enable = async mode => {
            const current = await manage('external-access/config');
            const config = { mode, port, cliMaxSessions: 2, maxPageSize: 64 };
            await manage('external-access/config', config, current.revision);
            const status = await manage('external-access/runtime');
            assert.equal(status.mode, mode);
            assert.equal(status.running, mode !== 'none');
        };
        const external = 'http://' + host + ':' + port;
        const api = (resource, body, expected) =>
            request(external, '/api/v1/bmp/' + resource, body ? 'POST' : 'GET', body, null, undefined, expected);
        const configPath = '/api/v2/external-access/config';
        await request(origin, configPath, 'GET', undefined, null, undefined, 401);
        const initial = await manage('external-access/config');
        assert.equal(initial.config.mode, 'none');
        await enable('http');
        await request(origin, configPath, 'PUT', { mode: 'none' }, token, initial.revision, 409);
        const current = await manage('external-access/config');
        const occupied = { mode: 'http', port: Number(new URL(origin).port) };
        await request(origin, configPath, 'PUT', occupied, token, current.revision, 400);
        assert.deepEqual(await manage('external-access/config'), current);
        assert.equal((await request(external, '/api/v1/status', 'GET')).port, port);
        assert.equal(await api('persistence/routes', { pageSize: 65 }, 400), 'INVALID_PARAMETER');
        assert.equal(await api('sessions', { padding: 'x'.repeat(65536) }, 413), 'REQUEST_TOO_LARGE');
        bmp = net.createConnection({ host, port: bmpConfig.port });
        await once(bmp, 'connect');
        bmp.on('error', error => {
            if (error.code !== 'ECONNRESET') console.error(error);
        });
        bmp.write(mockMessages());
        const live = await verifyHttp(api);
        await verifyPersistence(api, live);
        console.log('HTTP live BMP routes, statistics and persistence passed');
        await enable('cli');
        await verifyCli(live);
        console.log('CLI IDs, statistics, paging and route details matched HTTP');
        await enable('http');
        assert.equal((await changeBmp(false)).running, false);
        assert.equal((await api('status')).running, false);
        assert.equal(await api('clients', undefined, 409), 'BMP_NOT_RUNNING');
        assert.equal(await api('persistence/status', undefined, 409), 'BMP_NOT_RUNNING');
        assert.equal(await api('persistence/routes', { routeState: 'all' }, 409), 'BMP_NOT_RUNNING');
        assert.equal((await api('status')).running, false);
        assert.equal((await changeBmp(true)).running, true);
        await verifyPersistence(api, live);
        assert.equal((await changeBmp(false)).running, false);
        await enable('none');
        console.log('HTTP stopped BMP queries rejected and persisted routes verified after restart');
    } finally {
        bmp?.destroy();
        if (server.pid && server.exitCode === null && !server.signalCode) {
            const exited = once(server, 'exit');
            const kill = setTimeout(() => server.kill('SIGKILL'), 5000);
            server.kill();
            await exited;
            clearTimeout(kill);
        }
        await fs.rm(dir, { recursive: true, force: true });
    }
}

run().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
