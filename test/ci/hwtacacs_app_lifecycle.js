const assert = require('node:assert/strict');
const Module = require('node:module');
const C = require('../../electron/const/hwtacacsConst');
const { PROTOCOL_PROCESS_TIMEOUTS } = require('../../electron/worker/core/protocolProcessServices');

function deferred() {
    let resolve;
    let reject;
    const promise = new Promise((resolvePromise, rejectPromise) => {
        resolve = resolvePromise;
        reject = rejectPromise;
    });
    return { promise, resolve, reject };
}

function createHarness() {
    const fakes = {
        workers: [],
        dispatchers: [],
        factories: [],
        emitted: [],
        logs: [],
        loadCalls: 0,
        ensureFile: async () => '/fake/hwtacacs/hwtacacs-config.json',
        loadConfig: async config => ({ ...config, users: [], clients: [] }),
        onRequest: null
    };
    class FakeWorker {
        constructor(options) {
            this.options = options;
            this.requests = [];
            this.listeners = new Map();
            this.terminateCount = 0;
        }

        async sendRequest(op, data, options) {
            this.requests.push({ op, data, options });
            if (fakes.onRequest) {
                const result = fakes.onRequest(op, data, options);
                if (result !== undefined) return result;
            }
            return {
                status: 'success',
                data: op === C.HWTACACS_REQ_TYPES.START_HWTACACS ? { status: 'running', boundPort: 49 } : null,
                msg: 'ok'
            };
        }

        addEventListener(name, listener) {
            this.listeners.set(name, listener);
        }

        removeEventListener(name, listener) {
            if (this.listeners.get(name) === listener) this.listeners.delete(name);
        }

        async terminate() {
            this.terminateCount += 1;
        }
    }
    class FakeProcessFactory {
        constructor(filePath, options) {
            this.filePath = filePath;
            this.options = options;
            fakes.factories.push(this);
        }

        createLongRunningProcess() {
            const worker = new FakeWorker(this.options);
            fakes.workers.push(worker);
            return worker;
        }
    }
    class FakeDispatcher {
        constructor() {
            this.cleanupCount = 0;
            fakes.dispatchers.push(this);
        }

        setWebContents(sender) {
            this.sender = sender;
        }

        emit(type, data) {
            fakes.emitted.push({ type, data });
        }

        cleanup() {
            this.cleanupCount += 1;
            this.sender = null;
        }
    }
    const appPath = require.resolve('../../electron/app/hwtacacsApp');
    const originalLoad = Module._load;
    delete require.cache[appPath];
    Module._load = function loadWithHwtacacsStubs(request, parent, isMain) {
        if (parent?.filename === appPath) {
            if (request === 'electron') return { app: { getPath: () => '/fake/user-data' } };
            if (request === '../log/logger')
                return Object.fromEntries(
                    ['info', 'warn', 'error', 'debug'].map(level => [level, (...args) => fakes.logs.push(args)])
                );
            if (request === '../worker/core/workerPathResolver')
                return { resolveWorkerPath: relative => `/fake/${relative}` };
            if (request === '../worker/core/protocolProcessWithPromise') return FakeProcessFactory;
            if (request === '../utils/eventDispatcher') return FakeDispatcher;
            if (request === '../utils/hwtacacsConfigLoader')
                return {
                    ensureHwtacacsDefaultConfigFile: (...args) => fakes.ensureFile(...args),
                    loadHwtacacsRuntimeConfig: (...args) => {
                        fakes.loadCalls += 1;
                        return fakes.loadConfig(...args);
                    }
                };
        }
        return originalLoad.call(this, request, parent, isMain);
    };
    let HwtacacsApp;
    try {
        HwtacacsApp = require(appPath);
    } finally {
        Module._load = originalLoad;
        delete require.cache[appPath];
    }
    const handlers = new Map();
    const values = new Map();
    const store = {
        get: key => values.get(key),
        set: (key, value) => values.set(key, JSON.parse(JSON.stringify(value)))
    };
    const app = new HwtacacsApp({ handle: (channel, handler) => handlers.set(channel, handler) }, store);
    const event = { sender: { isDestroyed: () => false, send() {} } };
    return { app, fakes, handlers, values, event };
}

async function flush() {
    await new Promise(resolve => setImmediate(resolve));
}

async function testConfigurationAndForwarding() {
    const { app, fakes, handlers, values, event } = createHarness();
    assert.equal(handlers.size, 7);
    const input = {
        port: 49,
        maxHistory: 12,
        configFilePath: '/ignored/custom-config.json',
        bindAddress: '192.0.2.1',
        bindAddress6: '2001:db8::1',
        enableIpv6: false,
        runtimeStatus: { status: 'running', requestCount: 999 },
        users: [{ username: 'nas-user', password: 'FILE-USER-SECRET' }],
        clients: [{ ipAddress: '192.0.2.2', secret: 'FILE-CLIENT-SECRET' }]
    };
    const before = JSON.stringify(input);
    assert.equal((await app.handleSaveConfig(null, input)).status, 'success');
    assert.deepEqual(values.get('hwtacacs-config'), { port: 49, maxHistory: 12 });
    assert.equal(JSON.stringify(input), before, 'saving preferences must not mutate the supplied configuration');
    assert.deepEqual((await app.handleGetConfig()).data, {
        port: 49,
        maxHistory: 12,
        configFilePath: '/fake/hwtacacs/hwtacacs-config.json',
        runtimeStatus: { status: 'stopped', requestCount: 0, sessionCount: 0, connectionCount: 0 }
    });

    const runtime = { ...input, sharedSecret: 'FILE-SHARED-SECRET' };
    fakes.loadConfig = async () => runtime;
    app.logLevel = 'warn';
    assert.equal((await app.handleStart(event, { port: 49 })).status, 'success');
    assert.equal(fakes.factories[0].filePath, '/fake/services/hwtacacsWorker.js');
    assert.equal(fakes.factories[0].options.serviceName, 'netnexus.protocol.hwtacacs');
    const worker = fakes.workers[0];
    const start = worker.requests.find(request => request.op === C.HWTACACS_REQ_TYPES.START_HWTACACS);
    assert.equal(start.data.sharedSecret, 'FILE-SHARED-SECRET');
    assert.equal(start.data.users[0].password, 'FILE-USER-SECRET');
    assert.equal(start.data.logLevel, 'warn');
    assert.equal(fakes.dispatchers[0].sender, event.sender);
    const statusEvent = { type: C.HWTACACS_SUB_EVT_TYPES.SERVER_STATUS, data: { status: 'running', requestCount: 3 } };
    worker.listeners.get(C.HWTACACS_EVT_TYPES.HWTACACS_EVT)(statusEvent);
    assert.deepEqual(fakes.emitted, [
        { type: 'hwtacacs:event', data: { status: 'success', data: statusEvent, msg: '' } }
    ]);
    assert.equal((await app.handleGetConfig()).data.runtimeStatus.status, 'running');
    assert.equal((await app.handleGetConfig()).data.runtimeStatus.requestCount, 3);
    worker.listeners.get(C.HWTACACS_EVT_TYPES.HWTACACS_EVT)({
        type: C.HWTACACS_SUB_EVT_TYPES.REQUEST_RECEIVED,
        stats: { requestCount: 4, sessionCount: 2 }
    });
    assert.equal((await app.handleGetConfig()).data.runtimeStatus.requestCount, 4);
    assert.equal((await app.handleGetConfig()).data.runtimeStatus.sessionCount, 2);
    worker.listeners.get(C.HWTACACS_EVT_TYPES.HWTACACS_EVT)({
        type: C.HWTACACS_SUB_EVT_TYPES.HISTORY_CLEARED,
        data: null
    });
    assert.equal(
        (await app.handleGetConfig()).data.runtimeStatus.requestCount,
        0,
        'reopening the config page must restore the cleared history count'
    );
    assert.equal(JSON.stringify(fakes.logs).includes('FILE-'), false, 'runtime credentials must not enter app logs');
    await app.cleanupWorker();
    assert.equal(worker.terminateCount, 1);
    assert.equal(worker.listeners.size, 0);
    assert.equal(fakes.dispatchers[0].cleanupCount, 1);
    assert.equal(app.worker, null);
    assert.equal(app.eventDispatcher, null);
    assert.equal(app.eventHandler, null);
    await app.cleanupWorker();
    assert.equal(worker.terminateCount, 1, 'cleanup must be idempotent');
}

async function testDuplicateStart() {
    const { app, fakes, event } = createHarness();
    const ready = deferred();
    fakes.ensureFile = () => ready.promise;
    const starting = app.handleStart(event, { port: 49 });
    assert.equal(app.getHwtacacsRunning(), true, 'pending startup must count as running for shutdown coordination');
    assert.equal((await app.handleStart(event, { port: 49 })).status, 'error');
    assert.equal(fakes.workers.length, 0);
    ready.resolve('/fake/hwtacacs/hwtacacs-config.json');
    assert.equal((await starting).status, 'success');
    assert.equal(fakes.workers.length, 1, 'a duplicate request must not create a second process');
    await app.cleanupWorker();
}

async function testLegacyFileConfigRestoration() {
    const { app, fakes, values } = createHarness();
    values.set('hwtacacs-config', { port: 49 });
    fakes.loadConfig = async config => ({
        sharedSecret: 'LEGACY-SHARED-SECRET',
        rejectUnknownClients: true,
        ...config,
        users: [{ username: 'file-only-user', password: 'FILE-USER-SECRET' }],
        clients: [{ ipAddress: '192.0.2.1', secret: 'FILE-CLIENT-SECRET' }],
        bindAddress: '192.0.2.1',
        configFilePath: '/fake/hwtacacs/hwtacacs-config.json'
    });
    const response = await app.handleGetConfig();
    assert.equal(response.status, 'success');
    assert.equal(
        response.data.sharedSecret,
        'LEGACY-SHARED-SECRET',
        'a legacy scalar fallback must be visible in the editable controls'
    );
    assert.equal(response.data.rejectUnknownClients, true);
    assert.equal(response.data.port, 49);
    assert.equal(response.data.users, undefined, 'file-owned user passwords must not be exposed as form preferences');
    assert.equal(response.data.clients, undefined);
    assert.equal(response.data.bindAddress, undefined);
}

async function testCancelBeforeSpawn() {
    for (const phase of ['file', 'config']) {
        const { app, fakes, event } = createHarness();
        const ready = deferred();
        if (phase === 'file') fakes.ensureFile = () => ready.promise;
        else fakes.loadConfig = () => ready.promise;
        const starting = app.handleStart(event, { port: 49 });
        await flush();
        assert.equal((await app.handleStop()).status, 'success');
        ready.resolve(phase === 'file' ? '/fake/hwtacacs/config.json' : { port: 49, users: [], clients: [] });
        assert.equal((await starting).status, 'error', `stop during ${phase} loading must cancel startup`);
        assert.equal(fakes.workers.length, 0, 'cancelled startup must not leave a process behind');
        assert.equal(app.getHwtacacsRunning(), false);
    }
}

async function testCancelPendingProcessStart() {
    const { app, fakes, event } = createHarness();
    const ready = deferred();
    fakes.onRequest = op => (op === C.HWTACACS_REQ_TYPES.START_HWTACACS ? ready.promise : undefined);
    const starting = app.handleStart(event, { port: 49 });
    await flush();
    const worker = fakes.workers[0];
    assert.ok(worker);
    assert.equal((await app.handleStop()).status, 'success');
    const stop = worker.requests.find(request => request.op === C.HWTACACS_REQ_TYPES.STOP_HWTACACS);
    assert.equal(stop.options.timeoutMs, PROTOCOL_PROCESS_TIMEOUTS.STOP);
    assert.equal(worker.terminateCount, 1);
    ready.resolve({ status: 'success', data: { status: 'running' }, msg: 'late start' });
    assert.equal((await starting).status, 'error', 'a late success must not resurrect a cancelled service');
    assert.equal(worker.terminateCount, 1);
    assert.equal(worker.listeners.size, 0);
    assert.equal(app.getHwtacacsRunning(), false);
}

async function testUnexpectedExitAndOwnerIsolation() {
    const { app, fakes, event } = createHarness();
    await app.handleStart(event, { port: 49 });
    const first = fakes.workers[0];
    const firstDispatcher = fakes.dispatchers[0];
    first.options.onExit(23, first, { expected: false });
    assert.equal(app.worker, null);
    assert.equal(app.eventDispatcher, null);
    assert.equal(app.eventHandler, null);
    assert.equal(firstDispatcher.cleanupCount, 1);
    assert.equal(app.getHwtacacsRunning(), false);
    assert.equal((await app.handleGetConfig()).data.runtimeStatus.status, 'stopped');
    assert.equal(fakes.emitted.at(-1).type, 'hwtacacs:event');
    assert.equal(fakes.emitted.at(-1).data.data.type, C.HWTACACS_SUB_EVT_TYPES.SERVER_STATUS);
    assert.equal(fakes.emitted.at(-1).data.data.data.status, 'stopped');

    await app.handleStart(event, { port: 49 });
    const current = fakes.workers[1];
    const currentDispatcher = fakes.dispatchers[1];
    first.options.onExit(23, first, { expected: false });
    assert.equal(app.worker, current, 'an older process exit must not clear a newer service');
    assert.equal(currentDispatcher.cleanupCount, 0);
    current.options.onExit(0, current, { expected: true });
    assert.equal(app.worker, current, 'expected exits are owned by normal stop cleanup');
    assert.equal((await app.handleStop()).status, 'success');
    assert.equal(current.terminateCount, 1);
    assert.equal(current.listeners.size, 0);
    assert.equal(currentDispatcher.cleanupCount, 1);
    assert.equal(app.getHwtacacsRunning(), false);
}

async function testStartupFailures() {
    for (const phase of ['config', 'start', 'response']) {
        const { app, fakes, event } = createHarness();
        if (phase === 'config')
            fakes.loadConfig = async () => {
                throw new Error('invalid file config');
            };
        else if (phase === 'start') fakes.onRequest = () => Promise.reject(new Error('bind failure'));
        else fakes.onRequest = () => ({ status: 'error', msg: 'listener refused', data: null });
        assert.equal((await app.handleStart(event, { port: 49 })).status, 'error');
        assert.equal(app.getHwtacacsRunning(), false);
        assert.equal(app.worker, null);
        assert.equal(app.eventDispatcher, null);
        if (phase !== 'config') {
            assert.equal(fakes.workers[0].terminateCount, 1);
            assert.equal(fakes.workers[0].listeners.size, 0);
        } else assert.equal(fakes.workers.length, 0);
    }
}

async function testStopFailureStillCleansProcess() {
    const { app, fakes, event } = createHarness();
    await app.handleStart(event, { port: 49 });
    const worker = fakes.workers[0];
    fakes.onRequest = op => {
        if (op === C.HWTACACS_REQ_TYPES.STOP_HWTACACS) throw new Error('stop request failed');
    };
    assert.equal((await app.handleStop()).status, 'error');
    assert.equal(worker.terminateCount, 1, 'a failed stop request must still terminate its process');
    assert.equal(worker.listeners.size, 0);
    assert.equal(app.worker, null);
    assert.equal(app.eventDispatcher, null);
    assert.equal(app.getHwtacacsRunning(), false);
}

async function main() {
    await testConfigurationAndForwarding();
    await testLegacyFileConfigRestoration();
    await testDuplicateStart();
    await testCancelBeforeSpawn();
    await testCancelPendingProcessStart();
    await testUnexpectedExitAndOwnerIsolation();
    await testStartupFailures();
    await testStopFailureStillCleansProcess();
    console.log('HWTACACS app process lifecycle, cancellation and credential boundary tests passed');
}

main().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
