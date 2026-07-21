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
        sharedSecret: DEFAULT_HWTACACS_CONFIG.sharedSecret,
        rejectUnknownClients: false,
        clients: [
            { name: 'local-nas', ipAddress: '127.0.0.1', secret: DEFAULT_HWTACACS_CONFIG.sharedSecret, enabled: true },
            { name: 'local-nas-v6', ipAddress: '::1', secret: DEFAULT_HWTACACS_CONFIG.sharedSecret, enabled: true }
        ],
        users: cloneJson(DEFAULT_HWTACACS_CONFIG.users)
    };
}

async function ensureHwtacacsDefaultConfigFile(userDataPath) {
    const configFilePath = getDefaultHwtacacsConfigFilePath(userDataPath);
    await fs.promises.mkdir(path.dirname(configFilePath), { recursive: true });
    try {
        await fs.promises.access(configFilePath, fs.constants.F_OK);
    } catch (_) {
        await fs.promises.writeFile(
            configFilePath,
            JSON.stringify(buildDefaultHwtacacsFileConfig(), null, 2) + '\n',
            'utf8'
        );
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
    return { ...baseConfig, ...fileConfig, configFilePath };
}

module.exports = {
    buildDefaultHwtacacsFileConfig,
    ensureHwtacacsDefaultConfigFile,
    getDefaultHwtacacsConfigFilePath,
    loadHwtacacsRuntimeConfig
};
