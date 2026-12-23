const fs = require('fs');
const os = require('os');
const path = require('path');
const { execFile } = require('child_process');
const { promisify } = require('util');
const { app, shell } = require('electron');

const execFileAsync = promisify(execFile);

// Both source and destination names come from the bundled plugins, never from an IPC path.
const PLUGINS = new Map([
    ['bmp', { pluginName: 'BMP v4 TLV draft-20 (NetNexus)', pluginFilename: 'netnexus-bmp-v4-draft20.lua' }],
    ['lldp', { pluginName: 'NVIDIA LLDP Prefix Exceptions (NetNexus)', pluginFilename: 'netnexus-lldp-nvidia.lua' }]
]);

class WiresharkPluginInstaller {
    getTsharkCandidates() {
        const candidates = [];
        if (process.env.WIRESHARK_TSHARK_PATH) {
            candidates.push(process.env.WIRESHARK_TSHARK_PATH);
        }

        if (process.platform === 'darwin') {
            candidates.push('/Applications/Wireshark.app/Contents/MacOS/tshark');
        } else if (process.platform === 'win32') {
            const programFiles = process.env.ProgramFiles || 'C:\\Program Files';
            const programFilesX86 = process.env['ProgramFiles(x86)'] || 'C:\\Program Files (x86)';
            candidates.push(
                path.join(programFiles, 'Wireshark', 'tshark.exe'),
                path.join(programFilesX86, 'Wireshark', 'tshark.exe')
            );
        }

        candidates.push(process.platform === 'win32' ? 'tshark.exe' : 'tshark');
        return [...new Set(candidates.filter(Boolean))];
    }

    async findTsharkFolders() {
        for (const candidate of this.getTsharkCandidates()) {
            try {
                const { stdout } = await execFileAsync(candidate, ['-G', 'folders'], {
                    timeout: 5000,
                    windowsHide: true,
                    maxBuffer: 1024 * 1024
                });
                return {
                    tsharkPath: candidate,
                    foldersOutput: stdout
                };
            } catch (_error) {
                // Try the next candidate.
            }
        }

        return {
            tsharkPath: '',
            foldersOutput: ''
        };
    }

    parsePersonalLuaPluginDir(foldersOutput) {
        if (!foldersOutput) {
            return '';
        }

        const line = foldersOutput
            .split(/\r?\n/)
            .find(item => item.trim().toLowerCase().startsWith('personal lua plugins:'));
        if (!line) {
            return '';
        }

        return line.replace(/^\s*Personal Lua Plugins:\s*/i, '').trim();
    }

    getFallbackPluginDir() {
        if (process.platform === 'win32') {
            const appData = process.env.APPDATA || path.join(os.homedir(), 'AppData', 'Roaming');
            return path.join(appData, 'Wireshark', 'plugins');
        }

        return path.join(os.homedir(), '.local', 'lib', 'wireshark', 'plugins');
    }

    async resolvePluginDir() {
        // The settings page queries all plugins together. A later refresh should probe again.
        if (!this.folderQuery) {
            this.folderQuery = this.findTsharkFolders().finally(() => {
                this.folderQuery = null;
            });
        }
        const folders = await this.folderQuery;
        const wiresharkPluginDir = this.parsePersonalLuaPluginDir(folders.foldersOutput);
        return {
            tsharkPath: folders.tsharkPath,
            pluginDir: wiresharkPluginDir || this.getFallbackPluginDir(),
            detectedFromTshark: Boolean(wiresharkPluginDir)
        };
    }

    async filesMatch(sourcePath, installedPath) {
        try {
            const [source, installed] = await Promise.all([
                fs.promises.readFile(sourcePath),
                fs.promises.readFile(installedPath)
            ]);
            return source.equals(installed);
        } catch (_error) {
            return false;
        }
    }

    async getStatus(pluginId) {
        const plugin = PLUGINS.get(pluginId);
        if (!plugin) throw new Error('不支持的 Wireshark 插件');
        const sourcePath = path.join(__dirname, '..', 'resources', 'wireshark', plugin.pluginFilename);
        const sourceExists = fs.existsSync(sourcePath);
        const resolved = await this.resolvePluginDir();
        const installedPath = path.join(resolved.pluginDir, plugin.pluginFilename);
        const installed = fs.existsSync(installedPath);
        const upToDate = installed && sourceExists ? await this.filesMatch(sourcePath, installedPath) : false;

        return {
            pluginId,
            ...plugin,
            sourcePath,
            sourceExists,
            pluginDir: resolved.pluginDir,
            installedPath,
            installed,
            upToDate,
            tsharkPath: resolved.tsharkPath,
            detectedFromTshark: resolved.detectedFromTshark,
            appUserDataPath: app.getPath('userData')
        };
    }

    async install(pluginId) {
        const status = await this.getStatus(pluginId);
        if (!status.sourceExists) {
            throw new Error(`插件资源不存在: ${status.sourcePath}`);
        }

        await fs.promises.mkdir(status.pluginDir, { recursive: true });
        await fs.promises.copyFile(status.sourcePath, status.installedPath);
        return { ...status, installed: true, upToDate: true };
    }

    async uninstall(pluginId) {
        const status = await this.getStatus(pluginId);
        if (status.installed) {
            try {
                await fs.promises.unlink(status.installedPath);
            } catch (error) {
                if (error.code !== 'ENOENT') {
                    throw error;
                }
            }
        }
        return { ...status, installed: false, upToDate: false };
    }

    async openPluginDirectory() {
        const status = await this.getStatus('bmp');
        await fs.promises.mkdir(status.pluginDir, { recursive: true });
        const result = await shell.openPath(status.pluginDir);
        if (result) {
            throw new Error(result);
        }
        return status;
    }
}

module.exports = WiresharkPluginInstaller;
