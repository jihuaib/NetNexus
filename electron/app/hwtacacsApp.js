const { app } = require('electron');
const { successResponse, errorResponse } = require('../utils/responseUtils');
const logger = require('../log/logger');
const { resolveWorkerPath } = require('../worker/core/workerPathResolver');
const WorkerWithPromise = require('../worker/core/workerWithPromise');
const C = require('../const/hwtacacsConst');
const EventDispatcher = require('../utils/eventDispatcher');
const { ensureHwtacacsDefaultConfigFile, loadHwtacacsRuntimeConfig } = require('../utils/hwtacacsConfigLoader');

class HwtacacsApp {
    constructor(ipcMain, store) {
        this.ipcMain = ipcMain;
        this.store = store;
        this.configFileKey = 'hwtacacs-config';
        this.worker = null;
        this.logLevel = null;
        this.eventDispatcher = null;
        this.eventHandler = null;
        this.registerIpcHandlers();
    }

    registerIpcHandlers() {
        this.ipcMain.handle('hwtacacs:saveConfig', this.handleSaveConfig.bind(this));
        this.ipcMain.handle('hwtacacs:getConfig', this.handleGetConfig.bind(this));
        this.ipcMain.handle('hwtacacs:start', this.handleStart.bind(this));
        this.ipcMain.handle('hwtacacs:stop', this.handleStop.bind(this));
        this.ipcMain.handle('hwtacacs:getRequestList', this.handleGetRequestList.bind(this));
        this.ipcMain.handle('hwtacacs:clearRequestHistory', this.handleClearRequestHistory.bind(this));
        this.ipcMain.handle('hwtacacs:getSessionList', this.handleGetSessionList.bind(this));
    }

    sanitize(config) {
        const result = { ...(config || {}) };
        ['configFilePath', 'bindAddress', 'bindAddress6', 'enableIpv6', 'clients', 'users'].forEach(
            key => delete result[key]
        );
        return result;
    }

    async handleSaveConfig(_event, config) {
        try {
            this.store.set(this.configFileKey, this.sanitize(config));
            return successResponse(null, '配置保存成功');
        } catch (error) {
            logger.error('保存 HWTACACS+ 配置失败:', error);
            return errorResponse(`配置保存失败: ${error.message}`);
        }
    }

    async handleGetConfig() {
        try {
            const configFilePath = await ensureHwtacacsDefaultConfigFile(app.getPath('userData'));
            return successResponse(
                { ...this.sanitize(this.store.get(this.configFileKey)), configFilePath },
                '配置获取成功'
            );
        } catch (error) {
            return errorResponse(`配置获取失败: ${error.message}`);
        }
    }

    async handleStart(event, config) {
        if (this.worker) return errorResponse('HWTACACS+ 服务器已经启动');
        try {
            const configFilePath = await ensureHwtacacsDefaultConfigFile(app.getPath('userData'));
            const workerConfig = await loadHwtacacsRuntimeConfig(config, { configFilePath });
            if (this.logLevel) workerConfig.logLevel = this.logLevel;
            this.worker = new WorkerWithPromise(
                resolveWorkerPath('services/hwtacacsWorker.js')
            ).createLongRunningWorker();
            this.eventDispatcher = new EventDispatcher();
            this.eventDispatcher.setWebContents(event.sender);
            this.eventHandler = data => this.eventDispatcher.emit('hwtacacs:event', successResponse(data));
            this.worker.addEventListener(C.HWTACACS_EVT_TYPES.HWTACACS_EVT, this.eventHandler);
            const result = await this.worker.sendRequest(C.HWTACACS_REQ_TYPES.START_HWTACACS, workerConfig);
            if (result.status === 'success') return successResponse(result.data, result.msg);
            await this.cleanupWorker();
            return errorResponse(result.msg);
        } catch (error) {
            await this.cleanupWorker();
            return errorResponse(`启动 HWTACACS+ 服务器失败: ${error.message}`);
        }
    }

    async handleStop() {
        if (!this.worker) return errorResponse('HWTACACS+ 服务器未启动');
        try {
            const result = await this.worker.sendRequest(C.HWTACACS_REQ_TYPES.STOP_HWTACACS, null);
            return successResponse(result.data, result.msg);
        } catch (error) {
            return errorResponse(`停止 HWTACACS+ 服务器失败: ${error.message}`);
        } finally {
            await this.cleanupWorker();
        }
    }

    async request(type, fallback, defaultMessage) {
        if (!this.worker) return successResponse(fallback, 'HWTACACS+ 服务器未启动');
        try {
            const result = await this.worker.sendRequest(type, null);
            return successResponse(result.data ?? fallback, result.msg || defaultMessage);
        } catch (error) {
            return errorResponse(`${defaultMessage}失败: ${error.message}`);
        }
    }

    handleGetRequestList() {
        return this.request(C.HWTACACS_REQ_TYPES.GET_REQUEST_LIST, [], '获取请求日志');
    }
    handleClearRequestHistory() {
        return this.request(C.HWTACACS_REQ_TYPES.CLEAR_REQUEST_HISTORY, null, '清空请求日志');
    }
    handleGetSessionList() {
        return this.request(C.HWTACACS_REQ_TYPES.GET_SESSION_LIST, [], '获取会话列表');
    }

    async cleanupWorker() {
        if (this.worker && this.eventHandler)
            this.worker.removeEventListener(C.HWTACACS_EVT_TYPES.HWTACACS_EVT, this.eventHandler);
        if (this.worker) await this.worker.terminate();
        this.worker = null;
        if (this.eventDispatcher) this.eventDispatcher.cleanup();
        this.eventDispatcher = null;
        this.eventHandler = null;
    }

    getHwtacacsRunning() {
        return this.worker !== null;
    }
}

module.exports = HwtacacsApp;
