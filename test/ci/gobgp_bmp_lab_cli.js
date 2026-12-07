const assert = require('node:assert/strict');
const {
    DEFAULT_COLLECTOR_HOST,
    DEFAULT_COLLECTOR_PORT,
    execute,
    formatHelp,
    formatStatus,
    parseArgs
} = require('../../scripts/gobgp-bmp-lab-cli');
const {
    DEFAULT_ROUTES_PER_FAMILY,
    MAX_ROUTES_PER_FAMILY,
    GoBgpBmpLab
} = require('../../scripts/e2e-support/gobgp-bmp-lab');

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

async function main() {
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

    console.log('GoBGP BMP manual lab CLI tests passed');
}

main().catch(error => {
    console.error(error.stack || error.message);
    process.exitCode = 1;
});
