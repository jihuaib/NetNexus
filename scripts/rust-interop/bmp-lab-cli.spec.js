// Retain the argument, formatting and dispatch assertions of test/ci/gobgp_bmp_lab_cli.js.
const { test, expect, host, port } = require('../rust-e2e/server');
const { BMP_BGP_RIB_TYPE, BMP_ROUTE_STATE_FILTER } = require('../../electron/const/bmpConst');
const assert = require('node:assert/strict');
const {
    DEFAULT_COLLECTOR_HOST,
    DEFAULT_COLLECTOR_PORT,
    execute,
    formatHelp,
    formatStatus,
    parseArgs
} = require('../gobgp-bmp-lab-cli');
const { DEFAULT_ROUTES_PER_FAMILY, MAX_ROUTES_PER_FAMILY, GoBgpBmpLab } = require('../e2e-support/gobgp-bmp-lab');

function assertArgumentError(argv, pattern) {
    assert.throws(() => parseArgs(argv, {}), pattern);
}

function sampleStatus(overrides = {}) {
    return {
        exists: true,
        projectId: 'test-project',
        collectorHost: DEFAULT_COLLECTOR_HOST,
        collectorPort: DEFAULT_COLLECTOR_PORT,
        routesPerFamily: 2,
        expectedSourceRoutes: 22,
        expectedPersistedRoutes: 66,
        ipv4Established: true,
        ipv6Established: true,
        bgpEstablished: true,
        bmpConnected: false,
        ...overrides
    };
}

test('GoBGP manual BMP CLI arguments, route plans, status and command dispatch', async () => {
    assert.deepEqual(parseArgs(['start'], {}), {
        command: 'start',
        json: false,
        collectorHost: DEFAULT_COLLECTOR_HOST,
        collectorPort: DEFAULT_COLLECTOR_PORT,
        routesPerFamily: DEFAULT_ROUTES_PER_FAMILY,
        replace: false
    });
    assert.deepEqual(
        parseArgs(
            [
                'start',
                '--collector-port=21790',
                '--routes-per-family',
                '2048',
                '--collector-host',
                '192.0.2.10',
                '--replace',
                '--json'
            ],
            {}
        ),
        {
            command: 'start',
            json: true,
            collectorHost: '192.0.2.10',
            collectorPort: 21790,
            routesPerFamily: 2048,
            replace: true
        }
    );
    assert.deepEqual(
        parseArgs(['start'], {
            GOBGP_BMP_COLLECTOR_PORT: '31790',
            GOBGP_BMP_ROUTES_PER_FAMILY: '5',
            BMP_COLLECTOR_HOST: 'gateway.example'
        }),
        {
            command: 'start',
            json: false,
            collectorHost: 'gateway.example',
            collectorPort: 31790,
            routesPerFamily: 5,
            replace: false
        }
    );
    assert.deepEqual(parseArgs(['status', '--json'], {}), { command: 'status', json: true });
    assert.deepEqual(parseArgs(['stop'], {}), { command: 'stop', json: false });
    assert.deepEqual(parseArgs(['start', '--help'], {}), { command: 'help', json: false });

    assertArgumentError([], /缺少命令/u);
    assertArgumentError(['launch'], /未知命令/u);
    assertArgumentError(['start', '--unknown'], /未知参数/u);
    assertArgumentError(['start', 'unexpected'], /无法识别/u);
    assertArgumentError(['start', '--port'], /缺少参数值/u);
    assertArgumentError(['start', '--port', '0'], /1-65535/u);
    assertArgumentError(['start', '--port', '65536'], /1-65535/u);
    assertArgumentError(['start', '--port', '1.5'], /1-65535/u);
    assertArgumentError(['start', '--routes', '0'], /1-16000/u);
    assertArgumentError(['start', '--routes', String(MAX_ROUTES_PER_FAMILY + 1)], /1-16000/u);
    assertArgumentError(['start', '--routes', '2', '--routes-per-family', '3'], /参数重复/u);
    assertArgumentError(['start', '--port', '1790', '--collector-port', '1791'], /参数重复/u);
    assertArgumentError(['start', '--replace=true'], /不接受参数值/u);
    assert.equal(parseArgs(['start', '--collector-host=localhost'], {}).collectorHost, 'localhost');
    assert.equal(parseArgs(['start', '--collector-host=[::1]'], {}).collectorHost, '::1');
    assertArgumentError(['start', '--collector-host', 'two hosts'], /无效/u);
    assertArgumentError(['status', '--routes', '2'], /status 不支持参数/u);
    assertArgumentError(['stop', '--replace'], /stop 不支持参数/u);

    for (const [routesPerFamily, source, persisted] of [
        [1, 12, 36],
        [1024, 10242, 30726]
    ]) {
        const lab = new GoBgpBmpLab({ routesPerFamily, collectorPort: DEFAULT_COLLECTOR_PORT });
        assert.equal(lab.expectedSourceRouteCount, source);
        assert.equal(lab.expectedPersistedRouteCount, persisted);
    }
    assert.match(formatHelp(), /npm run gobgp:bmp:lab -- start/u);
    assert.match(formatHelp(), /--routes-per-family/u);
    assert.match(formatStatus({ exists: false }), /未启动/u);
    assert.match(formatStatus(sampleStatus()), /等待 NetNexus/u);
    assert.match(formatStatus(sampleStatus({ bmpConnected: true })), /已连接 NetNexus/u);

    const calls = [];
    const output = [];
    const status = sampleStatus();
    await execute(
        {
            command: 'start',
            json: false,
            collectorHost: DEFAULT_COLLECTOR_HOST,
            collectorPort: DEFAULT_COLLECTOR_PORT,
            routesPerFamily: 2,
            replace: false
        },
        {
            startManualLab: async options => {
                calls.push(['start', options.routesPerFamily]);
                return status;
            },
            write: value => output.push(value)
        }
    );
    await execute(
        { command: 'status', json: true },
        {
            getManualStatus: async () => {
                calls.push(['status']);
                return status;
            },
            write: value => output.push(value)
        }
    );
    await execute(
        { command: 'stop', json: false },
        {
            stopManualLab: async () => {
                calls.push(['stop']);
                return { stopped: true };
            },
            write: value => output.push(value)
        }
    );
    await execute(
        { command: 'help', json: false },
        {
            write: value => output.push(value)
        }
    );

    assert.deepEqual(calls, [['start', 2], ['status'], ['stop']]);
    assert.match(output[0], /已启动并完成路由配置/u);
    assert.equal(JSON.parse(output[1]).expectedSourceRoutes, 22);
    assert.match(output[2], /已停止并清理/u);
    assert.match(output[3], /GoBGP BMP 手工联调环境/u);
});

test('GoBGP manual CLI reports the Rust BMP collector and its three persisted route views', async ({ app }) => {
    const collectorPort = await port();
    const { revision } = await app.config('bmp', { port: collectorPort });
    const setRunning = running => app.api('bmp/runtime', 'PUT', { running, revision });
    const output = [];
    const run = (...args) => execute(parseArgs(args, {}), { write: line => output.push(line) });
    const poll = { timeout: 4 * 60 * 1000, intervals: [500] };

    // Use the actual manual supervisor. Never replace or stop an existing developer lab.
    const started = await run(
        'start',
        '--collector-host',
        host,
        '--collector-port',
        String(collectorPort),
        '--routes',
        '2'
    );
    let running = false;
    try {
        assert.match(output[0], /已启动并完成路由配置/u);
        assert.match(output[0], /等待 NetNexus/u);
        assert.equal(started.ipv4Established, true);
        assert.equal(started.ipv6Established, true);
        assert.equal(started.bgpEstablished, true);
        assert.equal(started.bmpConnected, false);
        assert.equal(started.collectorHost, host);
        assert.equal(started.collectorPort, collectorPort);
        assert.equal(started.routesPerFamily, 2);
        assert.equal(started.expectedSourceRoutes, 22);
        assert.equal(started.expectedPersistedRoutes, 66);
        assert.equal(
            Object.values(started.received).reduce((sum, count) => sum + count, 0),
            22
        );

        running = (await setRunning(true)).running;
        assert.equal(running, true);
        await expect
            .poll(async () => {
                const status = await run('status', '--json');
                const printed = JSON.parse(output.at(-1));
                assert.deepEqual(printed, status);
                assert.equal(printed.projectId, started.projectId);
                assert.equal(printed.expectedSourceRoutes, 22);
                return printed.bmpConnected;
            }, poll)
            .toBe(true);
        await run('status');
        assert.match(output.at(-1), /已连接 NetNexus/u);

        const routes = () =>
            app.api('bmp/routes/query', 'POST', {
                routeState: BMP_ROUTE_STATE_FILTER.ACTIVE,
                page: 1,
                pageSize: 100,
                includeTotal: true
            });
        await expect.poll(async () => (await routes()).total, poll).toBe(66);
        const { list } = await routes();
        const counts = new Map();
        for (const row of list) counts.set(row.ribType, (counts.get(row.ribType) || 0) + 1);
        assert.equal(counts.size, 3);
        assert.deepEqual([...counts.values()], [22, 22, 22]);
        assert.equal(counts.get(BMP_BGP_RIB_TYPE.PRE_ADJ_RIB_IN), 22);
        assert.equal(counts.get(BMP_BGP_RIB_TYPE.ADJ_RIB_IN), 22);
        assert.equal(counts.get('loc-rib'), 22);
    } finally {
        try {
            const owner = await run('status', '--json');
            assert.equal(owner.collectorPort, collectorPort);
            assert.equal((await run('stop')).stopped, true);
            assert.match(output.at(-1), /已停止并清理/u);
            assert.equal((await run('status')).exists, false);
            assert.match(output.at(-1), /未启动/u);
        } finally {
            if (running) assert.equal((await setRunning(false)).running, false);
        }
    }
});
