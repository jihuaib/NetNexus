const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { DEFAULT_HWTACACS_CONFIG } = require('../../electron/const/hwtacacsConst');
const {
    buildDefaultHwtacacsFileConfig,
    ensureHwtacacsDefaultConfigFile,
    getDefaultHwtacacsConfigFilePath,
    loadHwtacacsRuntimeConfig
} = require('../../electron/utils/hwtacacsConfigLoader');

async function main() {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'netnexus-hwtacacs-config-'));
    assert.equal(path.dirname(path.resolve(directory)), path.resolve(os.tmpdir()));
    const configFilePath = getDefaultHwtacacsConfigFilePath(directory);
    const write = value => fs.promises.writeFile(configFilePath, JSON.stringify(value), 'utf8');
    try {
        assert.throws(() => getDefaultHwtacacsConfigFilePath(''), /用户数据目录/u);
        assert.equal(await ensureHwtacacsDefaultConfigFile(directory), configFilePath);
        assert.equal(configFilePath, path.join(directory, 'hwtacacs', 'hwtacacs-config.json'));
        const initial = JSON.parse(await fs.promises.readFile(configFilePath, 'utf8'));
        assert.deepEqual(
            initial.users,
            DEFAULT_HWTACACS_CONFIG.users,
            'sample users must be explicit in the initial file'
        );
        assert.deepEqual(
            initial.clients.map(client => client.ipAddress),
            ['127.0.0.1', '::1']
        );
        assert.ok(
            initial.clients.every(client => !Object.hasOwn(client, 'secret')),
            'initial clients inherit the UI shared secret'
        );
        assert.equal(Object.hasOwn(initial, 'sharedSecret'), false);
        assert.equal(Object.hasOwn(initial, 'rejectUnknownClients'), false);
        const firstDefaults = buildDefaultHwtacacsFileConfig();
        firstDefaults.users[0].password = 'modified-copy';
        assert.deepEqual(
            buildDefaultHwtacacsFileConfig().users,
            initial.users,
            'default credentials must not share mutable file objects'
        );

        const fileConfig = {
            sharedSecret: 'legacy-file-secret',
            rejectUnknownClients: true,
            port: 49001,
            maxHistory: 77,
            clients: [{ name: 'nas', ipAddress: '192.0.2.1', secret: 'specific-client-secret' }],
            users: [{ username: 'operator', password: 'file-user-password', enabled: true }],
            bindAddress: '127.0.0.1',
            bindAddress6: '::1',
            enableIpv6: false
        };
        await write(fileConfig);
        const existing = await fs.promises.readFile(configFilePath, 'utf8');
        await Promise.all([ensureHwtacacsDefaultConfigFile(directory), ensureHwtacacsDefaultConfigFile(directory)]);
        assert.equal(
            await fs.promises.readFile(configFilePath, 'utf8'),
            existing,
            'creating defaults must never overwrite local credentials'
        );

        const uiConfig = {
            sharedSecret: 'edited-ui-secret',
            rejectUnknownClients: false,
            port: 49,
            maxHistory: 12,
            clients: [{ name: 'injected', ipAddress: '198.51.100.1', secret: 'injected-secret' }],
            users: [{ username: 'injected-user', password: 'injected-password' }],
            bindAddress: '0.0.0.0',
            bindAddress6: '::',
            enableIpv6: true
        };
        const before = JSON.stringify(uiConfig);
        const merged = await loadHwtacacsRuntimeConfig(uiConfig, { configFilePath });
        for (const key of ['sharedSecret', 'rejectUnknownClients', 'port', 'maxHistory']) {
            assert.deepEqual(merged[key], uiConfig[key], `UI ${key} must override legacy file scalar values`);
        }
        for (const key of ['clients', 'users', 'bindAddress', 'bindAddress6', 'enableIpv6']) {
            assert.deepEqual(merged[key], fileConfig[key], `${key} must remain owned by the JSON file`);
        }
        assert.equal(JSON.stringify(uiConfig), before, 'loading file settings must not mutate the renderer payload');
        assert.equal(merged.configFilePath, configFilePath);

        const legacy = await loadHwtacacsRuntimeConfig({}, { configFilePath });
        assert.equal(
            legacy.sharedSecret,
            fileConfig.sharedSecret,
            'legacy shared secrets must restore when UI has no saved value'
        );
        assert.equal(legacy.rejectUnknownClients, true);
        assert.equal(legacy.port, 49001);
        assert.deepEqual(legacy.users, fileConfig.users);
        await write({ users: [], clients: [], enableIpv6: false });
        const emptyUsers = await loadHwtacacsRuntimeConfig(uiConfig, { configFilePath });
        assert.deepEqual(emptyUsers.users, [], 'an explicit empty credential file must not restore sample users');
        assert.deepEqual(emptyUsers.clients, []);
        assert.equal(emptyUsers.enableIpv6, false);

        for (const value of [null, [], 'not-an-object', { users: {} }, { clients: {} }]) {
            await write(value);
            await assert.rejects(() => loadHwtacacsRuntimeConfig({}, { configFilePath }), /对象|数组/u);
        }
        await fs.promises.writeFile(configFilePath, '{invalid-json', 'utf8');
        await assert.rejects(() => loadHwtacacsRuntimeConfig({}, { configFilePath }), /配置文件读取失败/u);
        await assert.rejects(
            () => loadHwtacacsRuntimeConfig({}, { configFilePath: path.join(directory, 'missing.json') }),
            /配置文件读取失败/u
        );
        assert.deepEqual(await loadHwtacacsRuntimeConfig({ port: 49 }), { port: 49 });
        console.log('HWTACACS config file creation, credential ownership and UI precedence tests passed');
    } finally {
        fs.rmSync(directory, { recursive: true, force: true });
    }
}

main().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
