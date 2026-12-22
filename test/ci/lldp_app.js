const assert = require('node:assert/strict');
const LldpApp = require('../../electron/app/lldpApp');

async function main() {
    const handlers = new Map();
    const sender = {};
    const app = new LldpApp({ handle: (name, fn) => handlers.set(name, fn) }, sender);
    const invoke = (op, config) => handlers.get('lldp:' + op)({ sender }, config);
    const config = { mode: 'listen', interfaceId: 'test' };
    const workers = [];
    app.createWorker = () => {
        const worker = {
            terminated: false,
            addEventListener(name, listener) {
                assert.equal(name, 'lldp:failed');
                this.fail = listener;
            },
            async sendRequest(op, settings) {
                if (op === 'listInterfaces') return { data: [{ id: 'test' }] };
                if (op === 'start' && !settings.interfaceId) throw new Error('missing interface');
                return { data: { running: op !== 'stop', config, neighbors: [], error: '' } };
            },
            async terminate() {
                this.terminated = true;
            }
        };
        workers.push(worker);
        return worker;
    };

    assert.equal((await handlers.get('lldp:start')({ sender: {} }, config)).status, 'error');
    assert.equal(workers.length, 0);
    assert.deepEqual((await invoke('listInterfaces')).data, [{ id: 'test' }]);
    assert.equal(workers[0].terminated, true);
    assert.equal((await invoke('start', {})).msg, 'missing interface');
    assert.equal(workers[1].terminated, true);
    assert.equal(app.getLldpRunning(), false);

    const start = invoke('start', config);
    assert.equal((await invoke('start', config)).status, 'error');
    assert.equal((await start).data.running, true);
    assert.equal((await invoke('stop')).data.running, false);
    assert.equal(workers[2].terminated, true);
    assert.equal((await invoke('getState')).data.config.interfaceId, 'test');

    await invoke('start', config);
    const failure = { running: false, config, neighbors: [], error: 'link down' };
    workers[2].fail(failure);
    assert.equal(app.getLldpRunning(), true, 'a stale event must not stop the new session');
    workers[3].fail(failure);
    assert.equal(workers[3].terminated, true);
    assert.equal(app.getLldpRunning(), false);
    assert.deepEqual((await invoke('getState')).data, failure);
    console.log('LLDP IPC and worker lifecycle tests passed');
}

main().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
