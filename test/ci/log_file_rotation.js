const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { Worker } = require('node:worker_threads');
const logger = require('../../electron/log/logger');
const { logSqlTrace } = require('../../electron/log/sqliteLogger');
const { writeProtocolOutput } = require('../../electron/log/protocolOutputLogger');
const ProtocolProcessWithPromise = require('../../electron/worker/core/protocolProcessWithPromise');
const { DEFAULT_LOG_FILE_SETTINGS } = require('../../shared/logSettings');

const megabyte = 1024 * 1024;
let loggerId = 0;

function createFileLogger(filePath) {
    const raw = logger.raw().create({ logId: `file-policy-${loggerId++}`, errorHandler: null, eventLogger: null });
    Object.values(raw.transports).forEach(transport => {
        if (transport) transport.level = false;
    });
    Object.assign(raw.transports.file, {
        level: 'debug',
        format: '{text}',
        resolvePathFn: () => filePath
    });
    raw.transports.file = logger.registerFileTransport(raw.transports.file);
    return raw;
}

function testRotation(directory) {
    logger.setFileSettings({ logMaxSizeMb: 1, logMaxFiles: 3 });
    const unusedPath = path.join(directory, 'unused.log');
    createFileLogger(unusedPath);
    assert.equal(fs.existsSync(unusedPath), false, 'configuring a transport must not create an unused log');
    const filePath = path.join(directory, '[runtime].log');
    const raw = createFileLogger(filePath);
    const payload = 'x'.repeat(600 * 1024);
    for (let index = 1; index <= 5; index += 1) raw.info(`record-${index} ${payload}`);

    assert.deepEqual(fs.readdirSync(directory).sort(), ['[runtime].1.log', '[runtime].2.log', '[runtime].log']);
    for (const [fileName, record] of [
        ['[runtime].log', 5],
        ['[runtime].1.log', 4],
        ['[runtime].2.log', 3]
    ]) {
        const content = fs.readFileSync(path.join(directory, fileName), 'utf8');
        assert.ok(content.startsWith(`record-${record} `), 'rotation must preserve the newest records in order');
        assert.ok(
            Buffer.byteLength(content) <= megabyte,
            'ordinary records must rotate before crossing the size limit'
        );
    }

    logger.setFileSettings({ logMaxSizeMb: 1, logMaxFiles: 2 });
    assert.equal(
        fs.existsSync(path.join(directory, '[runtime].2.log')),
        false,
        'reducing retention must prune immediately'
    );
    logger.setFileSettings({ logMaxSizeMb: 1, logMaxFiles: 1 });
    assert.equal(fs.existsSync(path.join(directory, '[runtime].1.log')), false);
    raw.info(`record-6 ${payload}`);
    assert.deepEqual(fs.readdirSync(directory), ['[runtime].log']);
    assert.ok(fs.readFileSync(filePath, 'utf8').startsWith('record-6 '));
}

function testLegacyAndOversizedRecords(directory) {
    logger.setFileSettings({ logMaxSizeMb: 1, logMaxFiles: 3 });
    fs.mkdirSync(directory);
    fs.writeFileSync(path.join(directory, 'legacy.old.log'), 'previous-release');
    fs.writeFileSync(path.join(directory, 'other.old.log'), 'unrelated');
    fs.writeFileSync(path.join(directory, 'legacy.1a.log'), 'unrelated-number');
    const raw = createFileLogger(path.join(directory, 'legacy.log'));
    raw.info('new-release');
    assert.equal(fs.existsSync(path.join(directory, 'legacy.old.log')), false);
    assert.equal(fs.readFileSync(path.join(directory, 'legacy.1.log'), 'utf8'), 'previous-release');
    logger.setFileSettings({ logMaxSizeMb: 1, logMaxFiles: 1 });
    assert.equal(fs.existsSync(path.join(directory, 'legacy.1.log')), false);
    assert.equal(fs.readFileSync(path.join(directory, 'other.old.log'), 'utf8'), 'unrelated');
    assert.equal(fs.readFileSync(path.join(directory, 'legacy.1a.log'), 'utf8'), 'unrelated-number');

    logger.setFileSettings({ logMaxSizeMb: 1, logMaxFiles: 2 });
    const oversized = createFileLogger(path.join(directory, 'oversized.log'));
    const payload = '完整记录🚀'.repeat(100000);
    oversized.info(payload);
    oversized.info('after-oversized');
    assert.equal(fs.readFileSync(path.join(directory, 'oversized.1.log'), 'utf8').trim(), payload);
    assert.equal(fs.readFileSync(path.join(directory, 'oversized.log'), 'utf8').trim(), 'after-oversized');
}

function testArchiveFailure(directory) {
    logger.setFileSettings({ logMaxSizeMb: 1, logMaxFiles: 3 });
    const filePath = path.join(directory, 'unavailable-archive.log');
    const raw = createFileLogger(filePath);
    const originalRename = fs.renameSync;
    const originalConsoleWrite = logger.raw().transports.console.writeFn;
    try {
        fs.renameSync = (source, target) => {
            if (source === filePath) throw Object.assign(new Error('archive unavailable'), { code: 'EACCES' });
            return originalRename(source, target);
        };
        logger.raw().transports.console.writeFn = () => {};
        raw.info('x'.repeat(600 * 1024));
        assert.doesNotThrow(() => raw.info(`survives-archive-failure ${'y'.repeat(600 * 1024)}`));
        assert.match(fs.readFileSync(filePath, 'utf8'), /survives-archive-failure/);
        assert.ok(fs.statSync(filePath).size < megabyte, 'archive failure must use the bounded crop fallback');
    } finally {
        fs.renameSync = originalRename;
        logger.raw().transports.console.writeFn = originalConsoleWrite;
    }
}

function testDedicatedLoggers(directory) {
    const raw = logger.raw();
    const originalCreate = raw.create;
    const originalResolvePath = raw.transports.file.resolvePathFn;
    const originalConsoleLevel = raw.transports.console.level;
    const created = [];
    try {
        raw.transports.file.resolvePathFn = () => path.join(directory, 'main.log');
        raw.create = options => {
            const dedicated = originalCreate(options);
            created.push(dedicated);
            return dedicated;
        };
        logger.setLevel('debug');
        raw.transports.console.level = false;
        logSqlTrace('SQL policy test');
        writeProtocolOutput('netnexus.protocol.policy', 'info', 'output policy test');
        assert.equal(created.length, 2);

        logger.setFileSettings({ logMaxSizeMb: 7, logMaxFiles: 4 });
        for (const current of [raw, ...created]) {
            assert.equal(current.transports.file.maxSize, 7 * megabyte);
            assert.equal(current.transports.file.maxFiles, 4);
        }
        logger.setFileSettings({ logMaxSizeMb: 0, logMaxFiles: NaN });
        assert.deepEqual(logger.getFileSettings(), DEFAULT_LOG_FILE_SETTINGS);
        for (const current of [raw, ...created]) {
            assert.equal(current.transports.file.maxSize, 5 * megabyte);
            assert.equal(current.transports.file.maxFiles, 3);
        }
    } finally {
        raw.create = originalCreate;
        raw.transports.file.resolvePathFn = originalResolvePath;
        raw.transports.console.level = originalConsoleLevel;
        logger.setLevel('off');
    }
}

function waitForMessage(worker, predicate) {
    return new Promise((resolve, reject) => {
        const timeout = setTimeout(() => finish(new Error('Timed out waiting for worker log settings')), 5000);
        const onMessage = message => {
            if (predicate(message)) finish(null, message);
        };
        const finish = (error, message) => {
            clearTimeout(timeout);
            worker.off('message', onMessage);
            worker.off('error', finish);
            if (error) reject(error);
            else resolve(message);
        };
        worker.on('message', onMessage);
        worker.once('error', finish);
    });
}

async function testSharedThreadRotation(directory) {
    fs.mkdirSync(directory);
    logger.setFileSettings({ logMaxSizeMb: 1, logMaxFiles: 20 });
    const filePath = path.join(directory, 'shared.log');
    const expectedRecords = [];
    const gate = new Int32Array(new SharedArrayBuffer(4));
    const workers = [];
    const source = `
        const { parentPort, workerData } = require('node:worker_threads');
        const logger = require(workerData.loggerModule);
        const raw = logger.raw();
        raw.transports.file.resolvePathFn = () => workerData.filePath;
        raw.transports.file.format = '{text}';
        logger.setLevel('info');
        raw.transports.console.level = false;
        parentPort.on('message', ({ requestId, records, gated }) => {
            if (gated) {
                parentPort.postMessage({ armed: requestId });
                Atomics.wait(workerData.gate, 0, 0);
            }
            records.forEach(record => raw.info(record));
            parentPort.postMessage({ finished: requestId });
        });
        parentPort.postMessage({ ready: true });
    `;

    function assertFileSizes() {
        const fileNames = fs.readdirSync(directory);
        assert.ok(fileNames.length <= 20, 'shared log writers must obey the file retention limit');
        for (const fileName of fileNames) {
            assert.ok(
                fs.statSync(path.join(directory, fileName)).size <= megabyte,
                `${fileName} must account for writes from every thread before checking its size`
            );
        }
    }

    let requestIndex = 0;
    async function write(worker, records) {
        expectedRecords.push(...records);
        const requestId = ++requestIndex;
        const finished = waitForMessage(worker, message => message.finished === requestId);
        worker.postMessage({ requestId, records });
        await finished;
        assertFileSizes();
    }

    try {
        const ready = [];
        for (let index = 0; index < 2; index += 1) {
            const worker = new Worker(source, {
                eval: true,
                workerData: { loggerModule: require.resolve('../../electron/log/logger'), filePath, gate }
            });
            workers.push(worker);
            ready.push(waitForMessage(worker, message => message.ready));
        }
        await Promise.all(ready);

        // Prime both isolates' cached File.size before interleaving writes that
        // individually fit but together exceed the limit without a disk refresh.
        await write(workers[0], ['worker-0-prime']);
        await write(workers[1], ['worker-1-prime']);
        await write(workers[0], [`worker-0-sequential ${'x'.repeat(600 * 1024)}`]);
        await write(workers[1], [`worker-1-sequential ${'y'.repeat(600 * 1024)}`]);
        assert.ok(fs.readdirSync(directory).length >= 2, 'interleaved records must trigger rotation');

        const armed = [];
        const finished = [];
        workers.forEach((worker, index) => {
            const requestId = ++requestIndex;
            const records = Array.from(
                { length: 10 },
                (_, record) => `worker-${index}-concurrent-${record} ${String(index).repeat(200 * 1024)}`
            );
            expectedRecords.push(...records);
            armed.push(waitForMessage(worker, message => message.armed === requestId));
            finished.push(waitForMessage(worker, message => message.finished === requestId));
            worker.postMessage({ requestId, records, gated: true });
        });
        await Promise.all(armed);
        Atomics.store(gate, 0, 1);
        Atomics.notify(gate, 0);
        await Promise.all(finished);
        assertFileSizes();

        const actualRecords = fs
            .readdirSync(directory)
            .flatMap(fileName => fs.readFileSync(path.join(directory, fileName), 'utf8').trimEnd().split(/\r?\n/));
        assert.deepEqual(
            actualRecords.sort(),
            expectedRecords.sort(),
            'concurrent rotation must preserve each complete record exactly once when retention permits'
        );
    } finally {
        Atomics.store(gate, 0, 1);
        Atomics.notify(gate, 0);
        await Promise.all(workers.map(worker => worker.terminate()));
    }
}

async function testTerminatedWriterRecovery(directory) {
    fs.mkdirSync(directory);
    const filePath = path.join(directory, 'interrupted.log');
    const gate = new Int32Array(new SharedArrayBuffer(4));
    const worker = new Worker(
        `const fs = require('node:fs');
         const { parentPort, workerData } = require('node:worker_threads');
         const logger = require(workerData.loggerModule);
         const raw = logger.raw();
         raw.transports.file.resolvePathFn = () => workerData.filePath;
         raw.transports.file.format = '{text}';
         logger.setLevel('info');
         raw.transports.console.level = false;
         const originalWrite = fs.writeFileSync;
         fs.writeFileSync = (filePath, content, ...options) => {
             if (filePath === workerData.filePath && String(content).startsWith('interrupted-record')) {
                 parentPort.postMessage({ writing: true });
                 Atomics.wait(workerData.gate, 0, 0);
             }
             return originalWrite(filePath, content, ...options);
         };
         raw.info('interrupted-record');`,
        { eval: true, workerData: { loggerModule: require.resolve('../../electron/log/logger'), filePath, gate } }
    );
    try {
        await waitForMessage(worker, message => message.writing);
        await worker.terminate();
        const raw = createFileLogger(filePath);
        raw.info('after-termination');
        assert.equal(
            fs.readFileSync(filePath, 'utf8').trim(),
            'after-termination',
            'terminating a thread during a log write must release its lock for the next writer'
        );
    } finally {
        Atomics.store(gate, 0, 1);
        Atomics.notify(gate, 0);
        await worker.terminate();
    }
}

async function testThreadPropagation() {
    const initial = { logMaxSizeMb: 6, logMaxFiles: 7 };
    const changed = { logMaxSizeMb: 9, logMaxFiles: 2 };
    logger.setFileSettings(initial);
    const worker = new Worker(
        `const { parentPort, workerData } = require('node:worker_threads');
         const logger = require(workerData.loggerModule);
         logger.onFileSettingsChange(settings => parentPort.postMessage({ updated: settings }));
         parentPort.on('message', () => parentPort.postMessage({ current: logger.getFileSettings() }));
         parentPort.postMessage({ initial: logger.getFileSettings() });`,
        { eval: true, workerData: { loggerModule: require.resolve('../../electron/log/logger') } }
    );
    try {
        assert.deepEqual((await waitForMessage(worker, message => message.initial)).initial, initial);
        const updated = waitForMessage(worker, message => message.updated?.logMaxSizeMb === changed.logMaxSizeMb);
        logger.setFileSettings(changed);
        assert.deepEqual((await updated).updated, changed, 'existing threads must receive live updates');
    } finally {
        await worker.terminate();
    }
}

async function testProcessPropagation() {
    const initial = { logMaxSizeMb: 8, logMaxFiles: 6 };
    const changed = { logMaxSizeMb: 4, logMaxFiles: 2 };
    logger.setFileSettings(initial);
    const client = new ProtocolProcessWithPromise(path.join(__dirname, 'fixtures', 'log_file_settings_fixture.js'), {
        serviceName: 'netnexus.protocol.log-settings',
        defaultTimeoutMs: 5000
    }).createLongRunningProcess();
    try {
        assert.equal(
            client.transport,
            process.env.NETNEXUS_EXPECT_UTILITY_PROCESS === '1' ? 'utility-process' : 'child-process'
        );
        assert.deepEqual(
            (await client.sendRequest('settings')).data,
            initial,
            'new processes must inherit current settings'
        );
        assert.deepEqual((await client.sendRequest('start-nested')).data, initial);
        logger.setFileSettings(changed);
        assert.deepEqual(
            (await client.sendRequest('settings')).data,
            changed,
            'custom endpoints must consume live settings'
        );
        assert.deepEqual(
            (await client.sendRequest('nested-settings')).data,
            changed,
            'nested hosts must relay live settings'
        );
        await client.sendRequest('close-nested');
    } finally {
        await client.terminate();
    }
    assert.doesNotThrow(() => logger.setFileSettings(initial), 'exited hosts must unsubscribe from policy updates');
}

async function main() {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'netnexus-log-file-policy-'));
    const originalSettings = logger.getFileSettings();
    const originalLevel = logger.logLevel;
    try {
        assert.deepEqual(originalSettings, DEFAULT_LOG_FILE_SETTINGS);
        testRotation(directory);
        testLegacyAndOversizedRecords(path.join(directory, 'legacy'));
        testArchiveFailure(directory);
        testDedicatedLoggers(path.join(directory, 'dedicated'));
        await testSharedThreadRotation(path.join(directory, 'shared'));
        await testTerminatedWriterRecovery(path.join(directory, 'terminated'));
        await testThreadPropagation();
        await testProcessPropagation();
        console.log('Log file rotation, dedicated transports and live policy propagation tests passed');
    } finally {
        logger.setFileSettings(originalSettings);
        logger.setLevel(originalLevel);
        fs.rmSync(directory, { recursive: true, force: true });
    }
}

if (require.main === module) {
    main().catch(error => {
        console.error(error);
        process.exitCode = 1;
    });
}

module.exports = main;
