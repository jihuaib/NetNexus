const assert = require('node:assert/strict');
const fs = require('node:fs');
const Module = require('node:module');
const os = require('node:os');
const path = require('node:path');

function createHarness(directory) {
    const systemPath = require.resolve('../../electron/app/systemApp');
    const handlers = new Map();
    const opened = [];
    const exposed = {};
    const electron = {
        app: { getPath: () => directory },
        shell: {
            openPath: async target => {
                opened.push(target);
                return '';
            }
        },
        contextBridge: {
            exposeInMainWorld: (name, api) => {
                exposed[name] = api;
            }
        },
        ipcRenderer: { invoke: (channel, ...args) => handlers.get(channel)({}, ...args) }
    };
    const originalLoad = Module._load;
    Module._load = function load(request, parent, isMain) {
        if (request === 'electron') return electron;
        if (
            parent?.filename === systemPath &&
            request !== '../utils/responseUtils' &&
            request !== './wiresharkPluginInstaller'
        ) {
            // Only exercise SystemApp's IPC handlers, without initializing other services.
            return request === '../log/logger' ? { error() {} } : {};
        }
        return originalLoad.call(this, request, parent, isMain);
    };
    try {
        const Installer = require('../../electron/app/wiresharkPluginInstaller');
        const system = Object.create(require(systemPath).prototype);
        const installer = new Installer();
        installer.getFallbackPluginDir = () => path.join(directory, 'fallback');
        system.wiresharkPluginInstaller = installer;
        system.registerHandlers({ handle: (channel, fn) => handlers.set(channel, fn), on() {} });
        require('../../electron/preload');
        return { api: exposed.commonApi, installer, opened };
    } finally {
        Module._load = originalLoad;
    }
}

async function verify(directory) {
    const { api, installer, opened } = createHarness(directory);
    const pluginDir = path.join(directory, 'personal plugins');
    let probes = 0;
    installer.findTsharkFolders = async () => {
        probes++;
        return { tsharkPath: 'stub', foldersOutput: '  Personal Lua Plugins:\t' + pluginDir + '\r\n' };
    };

    for (const invalid of [undefined, null, 1, ['lldp'], { id: 'bmp' }, 'constructor', '__proto__', '../other.lua']) {
        assert.equal((await api.getWiresharkPluginStatus(invalid)).status, 'error');
        assert.equal((await api.installWiresharkPlugin(invalid)).status, 'error');
        assert.equal((await api.uninstallWiresharkPlugin(invalid)).status, 'error');
    }
    assert.equal(probes, 0, 'reject unsupported IDs before looking up any directory');
    const [bmp, lldp] = await Promise.all([api.getWiresharkBmpPluginStatus(), api.getWiresharkPluginStatus('lldp')]);
    assert.equal(probes, 1, 'parallel status requests share one tshark query');
    assert.equal(bmp.data.pluginFilename, 'netnexus-bmp-v4-draft20.lua');
    assert.equal(lldp.data.pluginFilename, 'netnexus-lldp-nvidia.lua');
    for (const { data } of [bmp, lldp]) {
        assert.equal(data.sourceExists, true, data.sourcePath);
        assert.equal(data.installed, false);
        assert.equal(data.detectedFromTshark, true);
        assert.equal(data.installedPath, path.join(pluginDir, data.pluginFilename));
    }
    assert.equal((await api.installWiresharkBmpPlugin()).data.upToDate, true);
    assert.equal(probes, 2, 'install resolves its destination once and returns the updated status');
    assert.equal((await api.installWiresharkPlugin('lldp')).data.upToDate, true);
    assert.deepEqual(fs.readFileSync(lldp.data.installedPath), fs.readFileSync(lldp.data.sourcePath));
    fs.writeFileSync(lldp.data.installedPath, '-- obsolete version');
    assert.equal((await api.getWiresharkPluginStatus('lldp')).data.upToDate, false);
    assert.equal((await api.getWiresharkPluginStatus('bmp')).data.upToDate, true);
    await api.installWiresharkPlugin('lldp');
    assert.equal((await api.getWiresharkPluginStatus('lldp')).data.upToDate, true);
    assert.equal((await api.openWiresharkPluginDirectory()).status, 'success');
    assert.deepEqual(opened, [pluginDir]);
    assert.equal((await api.uninstallWiresharkBmpPlugin()).data.installed, false);
    assert.equal(fs.existsSync(bmp.data.installedPath), false);
    assert.equal(fs.existsSync(lldp.data.installedPath), true);
    assert.equal((await api.uninstallWiresharkPlugin('lldp')).data.installed, false);
    assert.equal((await api.uninstallWiresharkPlugin('lldp')).status, 'success');
    assert.deepEqual(fs.readdirSync(pluginDir), []);

    installer.findTsharkFolders = async () => ({ tsharkPath: '', foldersOutput: '' });
    const fallback = await api.getWiresharkPluginStatus('lldp');
    assert.equal(fallback.data.pluginDir, installer.getFallbackPluginDir());
    assert.equal(fallback.data.detectedFromTshark, false);
}

const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'netnexus-wireshark-'));
verify(directory)
    .then(() => console.log('Wireshark plugin installer and IPC tests passed'))
    .catch(error => {
        console.error(error);
        process.exitCode = 1;
    })
    .finally(() => fs.rmSync(directory, { recursive: true, force: true }));
