const assert = require('node:assert/strict');
const Module = require('node:module');
const { DEFAULT_LOG_FILE_SETTINGS, LOG_FILE_LIMITS, normalizeLogFileSettings } = require('../../shared/logSettings');

function loadSystemAppClass() {
    const originalLoad = Module._load;
    const calls = [];
    let fileSettings = { ...DEFAULT_LOG_FILE_SETTINGS };
    const logger = {
        info() {},
        warn() {},
        error() {},
        setLevel(logLevel) {
            calls.push(['level', logLevel]);
        },
        setFileSettings(settings) {
            calls.push(['files', { ...settings }]);
            fileSettings = normalizeLogFileSettings(settings);
            return { ...fileSettings };
        },
        getFileSettings() {
            return { ...fileSettings };
        }
    };
    const stubbedDependencies = new Set([
        './bgpApp',
        './toolsApp',
        './bmpApp',
        './rpkiApp',
        './ftpApp',
        './snmpApp',
        './dhcpApp',
        './ntpApp',
        './radiusApp',
        './hwtacacsApp',
        './tftpApp',
        './syslogApp',
        './grpcApp',
        './yangApp',
        './netconfApp',
        './updater',
        './nativeApp',
        './externalApiServer',
        './cli',
        './wiresharkPluginInstaller',
        '../utils/secureCredentialStore',
        './tcpAoSettingsLifecycleGate',
        '../utils/changelogState'
    ]);
    class DummyDependency {}
    Module._load = function loadWithSystemAppStubs(request, parent, isMain) {
        if (request === 'electron') {
            return { app: {}, dialog: {}, BrowserWindow: {} };
        }
        if (request === 'electron-store' || stubbedDependencies.has(request)) {
            return DummyDependency;
        }
        if (request === '../log/logger') {
            return logger;
        }
        if (request === './bmpApiRoutes') {
            return () => [];
        }
        return originalLoad.call(this, request, parent, isMain);
    };
    try {
        return { SystemApp: require('../../electron/app/systemApp'), logger, calls };
    } finally {
        Module._load = originalLoad;
    }
}

function createStore(initialSettings) {
    const values = new Map();
    const copy = value => (value === undefined ? undefined : JSON.parse(JSON.stringify(value)));
    if (initialSettings !== undefined) {
        values.set('GeneralSettings', copy(initialSettings));
    }
    return {
        get(key) {
            return copy(values.get(key));
        },
        set(key, value) {
            values.set(key, copy(value));
        },
        delete(key) {
            values.delete(key);
        }
    };
}

function createHarness(SystemApp, calls, store = createStore()) {
    const systemApp = Object.create(SystemApp.prototype);
    Object.assign(systemApp, {
        store,
        generalSettingsFileKey: 'GeneralSettings',
        toolsSettingsFileKey: 'ToolsSettings',
        updateSettingsFileKey: 'UpdateSettings',
        apiSettingsFileKey: 'ApiSettings',
        currentLogLevel: 'off',
        toolsApp: {
            setMaxMessageHistory() {
                calls.push(['tools']);
            },
            setMaxStringHistory() {}
        },
        ftpApp: { setMaxFtpUser() {} },
        updaterApp: { updateSettings() {} },
        updateStartupProgress() {},
        async applyApiSettings() {}
    });
    return systemApp;
}

function assertSettingsResponse(systemApp, expected) {
    const response = systemApp.handleGetGeneralSettings();
    assert.equal(response.status, 'success');
    assert.deepEqual(response.data, expected);
}

function testNormalization() {
    const defaults = { logMaxSizeMb: 5, logMaxFiles: 3 };
    assert.deepEqual(DEFAULT_LOG_FILE_SETTINGS, defaults);
    for (const settings of [undefined, null, false, 1, 'settings', [], {}]) {
        assert.deepEqual(normalizeLogFileSettings(settings), defaults);
    }
    assert.deepEqual(normalizeLogFileSettings({ logMaxSizeMb: 1024, logMaxFiles: 100 }), {
        logMaxSizeMb: 1024,
        logMaxFiles: 100
    });
    assert.deepEqual(normalizeLogFileSettings({ logMaxSizeMb: 1, logMaxFiles: 1 }), {
        logMaxSizeMb: 1,
        logMaxFiles: 1
    });
    const invalidValues = [undefined, null, false, true, '', '2', 0, -1, 1.5, NaN, Infinity, {}, []];
    for (const field of Object.keys(defaults)) {
        for (const value of [...invalidValues, LOG_FILE_LIMITS[field].max + 1]) {
            const settings = { logMaxSizeMb: 16, logMaxFiles: 8, [field]: value, unrelated: true };
            const expected = { logMaxSizeMb: 16, logMaxFiles: 8, [field]: defaults[field] };
            assert.deepEqual(normalizeLogFileSettings(settings), expected, `${field} must reject ${String(value)}`);
        }
    }
    const input = { logMaxSizeMb: 16, logMaxFiles: 8, theme: 'dark' };
    assert.deepEqual(normalizeLogFileSettings(input), { logMaxSizeMb: 16, logMaxFiles: 8 });
    assert.deepEqual(input, { logMaxSizeMb: 16, logMaxFiles: 8, theme: 'dark' }, 'normalization must not mutate input');
}

async function testPersistence(SystemApp, logger, calls) {
    const store = createStore();
    const systemApp = createHarness(SystemApp, calls, store);
    assertSettingsResponse(systemApp, { ...DEFAULT_LOG_FILE_SETTINGS, logLevel: 'off' });

    const response = systemApp.handleSaveGeneralSettings({
        logLevel: 'debug',
        logMaxSizeMb: 16,
        logMaxFiles: 8,
        theme: 'dark'
    });
    assert.equal(response.status, 'success');
    const persistedSettings = { logMaxSizeMb: 16, logMaxFiles: 8, theme: 'dark' };
    assert.deepEqual(store.get('GeneralSettings'), persistedSettings);
    assert.deepEqual(logger.getFileSettings(), { logMaxSizeMb: 16, logMaxFiles: 8 });
    assertSettingsResponse(systemApp, { ...persistedSettings, logLevel: 'debug' });

    calls.length = 0;
    const restartedSystemApp = createHarness(SystemApp, calls, store);
    await restartedSystemApp.loadSettings();
    assert.deepEqual(calls[0], ['files', { logMaxSizeMb: 16, logMaxFiles: 8 }]);
    assert.ok(calls.findIndex(call => call[0] === 'tools') > 0, 'file limits must be applied before loading tools');
    assert.ok(calls.some(call => call[0] === 'level' && call[1] === 'off'));
    assert.deepEqual(store.get('GeneralSettings'), persistedSettings);
    assertSettingsResponse(restartedSystemApp, { ...persistedSettings, logLevel: 'off' });
}

async function testLegacyAndInvalidSettings(SystemApp, logger, calls) {
    for (const legacySettings of [undefined, { logLevel: 'debug' }, { logLevel: 'warn', theme: 'light' }]) {
        const store = createStore(legacySettings);
        const systemApp = createHarness(SystemApp, calls, store);
        systemApp.currentLogLevel = 'info';
        await systemApp.loadSettings();
        const extraSettings = legacySettings?.theme ? { theme: legacySettings.theme } : {};
        assertSettingsResponse(systemApp, { ...extraSettings, ...DEFAULT_LOG_FILE_SETTINGS, logLevel: 'off' });
        assert.equal(store.get('GeneralSettings')?.logLevel, undefined, 'legacy log levels must be removed');
        assert.deepEqual(logger.getFileSettings(), DEFAULT_LOG_FILE_SETTINGS);
    }

    const systemApp = createHarness(
        SystemApp,
        calls,
        createStore({ logLevel: 'debug', logMaxSizeMb: '100', logMaxFiles: -1, theme: 'dark' })
    );
    await systemApp.loadSettings();
    assert.deepEqual(logger.getFileSettings(), DEFAULT_LOG_FILE_SETTINGS);
    assertSettingsResponse(systemApp, { theme: 'dark', ...DEFAULT_LOG_FILE_SETTINGS, logLevel: 'off' });

    const response = systemApp.handleSaveGeneralSettings({ logLevel: 'warn', logMaxSizeMb: 0, logMaxFiles: 101 });
    assert.equal(response.status, 'success');
    assert.deepEqual(systemApp.store.get('GeneralSettings'), DEFAULT_LOG_FILE_SETTINGS);
    assert.deepEqual(logger.getFileSettings(), DEFAULT_LOG_FILE_SETTINGS);
    assertSettingsResponse(systemApp, { ...DEFAULT_LOG_FILE_SETTINGS, logLevel: 'warn' });
}

async function main() {
    testNormalization();
    const { SystemApp, logger, calls } = loadSystemAppClass();
    await testPersistence(SystemApp, logger, calls);
    await testLegacyAndInvalidSettings(SystemApp, logger, calls);
    console.log('Log file settings tests passed');
}

main().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
