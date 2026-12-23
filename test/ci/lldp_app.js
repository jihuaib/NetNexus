const assert = require('node:assert/strict');
const LldpApp = require('../../electron/app/lldpApp');

async function main() {
    const handlers = new Map();
    const sender = {};
    const first = '04020000000001:0531';
    const second = '04020000000001:0532';
    const offline = '04020000000002:0531';
    const windows = new Map([
        [{}, { monitorId: 'lldp-prefixes', neighborId: first }],
        [{}, { monitorId: 'lldp-prefixes', neighborId: second }],
        [{}, { monitorId: 'lldp-prefixes', neighborId: offline }],
        [{}, { monitorId: 'bmp-client', neighborId: first }]
    ]);
    const [monitorA, monitorB, monitorC, bmp] = windows.keys();
    const app = new LldpApp({ handle: (name, fn) => handlers.set(name, fn) }, sender, {
        resolveLldpMonitorContext: event => windows.get(event.sender)
    });
    const query = async (sender, options) => handlers.get('lldp:getNeighborPrefixes')({ sender }, options);
    const detail = (id, running) => ({
        running,
        neighbor: { id },
        receiver: { exceptions: [id === first ? '10.0.0.0/8' : '2001:db8::/32'] }
    });
    const invoke = (op, config) => handlers.get('lldp:' + op)({ sender }, config);
    const config = { mode: 'listen', interfaceId: 'test' };
    app.logLevel = 'debug';
    const workers = [];
    app.createWorker = () => {
        const worker = {
            terminated: false,
            addEventListener(name, listener) {
                assert.equal(name, 'lldp:failed');
                this.fail = listener;
            },
            async sendRequest(op, settings) {
                if (op === 'listInterfaces' || op === 'start') assert.equal(settings.logLevel, 'debug');
                if (op === 'listInterfaces') return { data: [{ id: 'test' }] };
                if (op === 'start' && !settings.interfaceId) throw new Error('missing interface');
                if (op === 'getNeighborPrefixes') return { data: detail(settings.neighborId, true) };
                if (op === 'stop') {
                    return {
                        data: {
                            running: false,
                            config,
                            neighbors: [],
                            receiver: { history: [{ neighborId: first }, { neighborId: offline }] },
                            neighborSnapshots: [detail(first, false), detail(second, false)]
                        }
                    };
                }
                return { data: { running: true, config, neighbors: [], error: '' } };
            },
            async terminate() {
                this.terminated = true;
            }
        };
        workers.push(worker);
        return worker;
    };

    assert.equal((await handlers.get('lldp:start')({ sender: {} }, config)).status, 'error');
    for (const other of [sender, {}, bmp]) assert.equal((await query(other)).status, 'error');
    for (const op of ['listInterfaces', 'start', 'stop', 'clearNeighbors', 'getState']) {
        assert.equal((await handlers.get('lldp:' + op)({ sender: monitorA }, config)).status, 'error');
    }
    assert.equal(workers.length, 0);
    assert.deepEqual((await invoke('listInterfaces')).data, [{ id: 'test' }]);
    assert.equal(workers[0].terminated, true);
    assert.equal((await invoke('start', {})).msg, 'missing interface');
    assert.equal(workers[1].terminated, true);
    assert.equal(app.getLldpRunning(), false);

    const start = invoke('start', config);
    assert.equal((await invoke('start', config)).status, 'error');
    assert.equal((await start).data.running, true);
    assert.deepEqual((await query(monitorA, { neighborId: second })).data, detail(first, true));
    assert.deepEqual((await query(monitorB)).data, detail(second, true));
    assert.equal(app.state.config, config);
    const stopped = (await invoke('stop')).data;
    assert.equal(stopped.running, false);
    assert.equal('neighborSnapshots' in stopped, false);
    assert.equal(workers[2].terminated, true);
    assert.equal((await invoke('getState')).data.config.interfaceId, 'test');
    assert.deepEqual((await query(monitorA)).data, detail(first, false));
    assert.deepEqual((await query(monitorB)).data, detail(second, false));
    const expired = (await query(monitorC)).data;
    assert.equal(expired.neighbor, null);
    assert.deepEqual(expired.receiver.exceptions, []);
    assert.deepEqual(expired.receiver.history, [{ neighborId: offline }]);

    await invoke('start', config);
    assert.deepEqual((await query(monitorB)).data, detail(second, true));
    const failure = { running: false, config, neighbors: [], error: 'link down' };
    workers[2].fail(failure);
    assert.equal(app.getLldpRunning(), true, 'a stale event must not stop the new session');
    workers[3].fail(failure);
    assert.equal(workers[3].terminated, true);
    assert.equal(app.getLldpRunning(), false);
    assert.deepEqual((await invoke('getState')).data, failure);
    assert.deepEqual((await query(monitorA)).data.receiver.exceptions, []);
    console.log('LLDP IPC and worker lifecycle tests passed');
}

main().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
