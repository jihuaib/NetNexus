const fs = require('fs');
const path = require('path');
const { DEFAULT_HWTACACS_CONFIG } = require('../const/hwtacacsConst');

function cloneJson(value) {
    return JSON.parse(JSON.stringify(value));
}

function getDefaultHwtacacsConfigFilePath(userDataPath) {
    if (!userDataPath) throw new Error('缺少应用用户数据目录');
    return path.join(userDataPath, 'hwtacacs', 'hwtacacs-config.json');
}

function buildDefaultHwtacacsFileConfig() {
    return {
        clients: [
            { name: 'local-nas', ipAddress: '127.0.0.1', enabled: true },
            { name: 'local-nas-v6', ipAddress: '::1', enabled: true }
        ],
        users: cloneJson(DEFAULT_HWTACACS_CONFIG.users)
    };
}

async function ensureHwtacacsDefaultConfigFile(userDataPath) {
    const configFilePath = getDefaultHwtacacsConfigFilePath(userDataPath);
    await fs.promises.mkdir(path.dirname(configFilePath), { recursive: true });
    try {
        await fs.promises.writeFile(configFilePath, JSON.stringify(buildDefaultHwtacacsFileConfig(), null, 2) + '\n', {
            encoding: 'utf8',
            flag: 'wx',
            mode: 0o600
        });
    } catch (error) {
        if (error.code !== 'EEXIST') throw error;
    }
    return configFilePath;
}

async function loadHwtacacsRuntimeConfig(config = {}, options = {}) {
    const baseConfig = { ...(config || {}) };
    const configFilePath = String(options.configFilePath || baseConfig.configFilePath || '').trim();
    if (!configFilePath) return baseConfig;
    let fileConfig;
    try {
        fileConfig = JSON.parse(await fs.promises.readFile(configFilePath, 'utf8'));
    } catch (error) {
        throw new Error(`HWTACACS+ 配置文件读取失败: ${error.message}`);
    }
    if (!fileConfig || typeof fileConfig !== 'object' || Array.isArray(fileConfig))
        throw new Error('HWTACACS+ 配置文件顶层必须是对象');
    if (fileConfig.clients !== undefined && !Array.isArray(fileConfig.clients))
        throw new Error('HWTACACS+ 配置文件中的 clients 必须是数组');
    if (fileConfig.users !== undefined && !Array.isArray(fileConfig.users))
        throw new Error('HWTACACS+ 配置文件中的 users 必须是数组');
    const runtimeConfig = { ...fileConfig, ...baseConfig, configFilePath };
    // Device identities and local credentials belong to the JSON file. UI
    // controls take precedence over legacy scalar values in that file.
    for (const key of ['clients', 'users', 'bindAddress', 'bindAddress6', 'enableIpv6']) {
        if (Object.prototype.hasOwnProperty.call(fileConfig, key)) runtimeConfig[key] = fileConfig[key];
    }
    return runtimeConfig;
}

module.exports = {
    buildDefaultHwtacacsFileConfig,
    ensureHwtacacsDefaultConfigFile,
    getDefaultHwtacacsConfigFilePath,
    loadHwtacacsRuntimeConfig
};
