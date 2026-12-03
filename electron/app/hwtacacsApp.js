const { app } = require('electron');
const { successResponse, errorResponse } = require('../utils/responseUtils');
const logger = require('../log/logger');
const { resolveWorkerPath } = require('../worker/core/workerPathResolver');
const ProtocolProcessWithPromise = require('../worker/core/protocolProcessWithPromise');
const { PROTOCOL_PROCESS_SERVICES, PROTOCOL_PROCESS_TIMEOUTS } = require('../worker/core/protocolProcessServices');
const C = require('../const/hwtacacsConst');
const EventDispatcher = require('../utils/eventDispatcher');
const { ensureHwtacacsDefaultConfigFile, loadHwtacacsRuntimeConfig } = require('../utils/hwtacacsConfigLoader');

class HwtacacsApp {
    constructor(ipcMain, store) {
        this.ipcMain = ipcMain;
        this.store = store;
        this.configFileKey = 'hwtacacs-config';
        this.worker = null;
        this.hwtacacsStarting = false;
        this.hwtacacsStartGeneration = 0;
        this.runtimeStatus = { status: 'stopped', requestCount: 0, sessionCount: 0, connectionCount: 0 };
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
        ['configFilePath', 'bindAddress', 'bindAddress6', 'enableIpv6', 'clients', 'users', 'runtimeStatus'].forEach(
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
            const config = await loadHwtacacsRuntimeConfig(this.sanitize(this.store.get(this.configFileKey)), {
                configFilePath
            });
            return successResponse(
                {
                    ...this.sanitize(config),
                    configFilePath,
                    runtimeStatus: {
                        ...this.runtimeStatus,
                        status: this.hwtacacsStarting ? 'starting' : this.worker ? 'running' : 'stopped'
                    }
                },
                '配置获取成功'
            );
        } catch (error) {
            return errorResponse(`配置获取失败: ${error.message}`);
        }
    }

    async handleStart(event, config) {
        if (this.worker || this.hwtacacsStarting) return errorResponse('HWTACACS+ 服务器已经启动或正在启动');
        this.hwtacacsStarting = true;
        const generation = ++this.hwtacacsStartGeneration;
        const ensureCurrentStart = () => {
            if (generation !== this.hwtacacsStartGeneration) throw new Error('HWTACACS+ 服务器启动已取消');
        };
        try {
            const configFilePath = await ensureHwtacacsDefaultConfigFile(app.getPath('userData'));
            ensureCurrentStart();
            const workerConfig = await loadHwtacacsRuntimeConfig(this.sanitize(config), { configFilePath });
            ensureCurrentStart();
            if (this.logLevel) workerConfig.logLevel = this.logLevel;
            this.worker = new ProtocolProcessWithPromise(resolveWorkerPath('services/hwtacacsWorker.js'), {
                serviceName: PROTOCOL_PROCESS_SERVICES.HWTACACS,
                onExit: (_code, client, exit = {}) => {
                    if (this.worker !== client || exit.expected) return;
                    this.runtimeStatus = { status: 'stopped', requestCount: 0, sessionCount: 0, connectionCount: 0 };
                    this.eventDispatcher?.emit(
                        'hwtacacs:event',
                        successResponse({
                            type: C.HWTACACS_SUB_EVT_TYPES.SERVER_STATUS,
                            data: { ...this.runtimeStatus, message: 'HWTACACS+ 协议进程已退出' }
                        })
                    );
                    this.worker = null;
                    this.eventDispatcher?.cleanup();
                    this.eventDispatcher = null;
                    this.eventHandler = null;
                }
            }).createLongRunningProcess();
            this.eventDispatcher = new EventDispatcher();
            this.eventDispatcher.setWebContents(event.sender);
            const dispatcher = this.eventDispatcher;
            this.eventHandler = data => {
                if (data.type === C.HWTACACS_SUB_EVT_TYPES.SERVER_STATUS) {
                    this.runtimeStatus = { ...this.runtimeStatus, ...data.data };
                }
                if (data.type === C.HWTACACS_SUB_EVT_TYPES.HISTORY_CLEARED) this.runtimeStatus.requestCount = 0;
                if (data.type === C.HWTACACS_SUB_EVT_TYPES.SESSION_UPDATED)
                    this.runtimeStatus.sessionCount = data.data?.sessionCount ?? this.runtimeStatus.sessionCount;
                if (data.stats) this.runtimeStatus = { ...this.runtimeStatus, ...data.stats };
                dispatcher.emit('hwtacacs:event', successResponse(data));
            };
            this.worker.addEventListener(C.HWTACACS_EVT_TYPES.HWTACACS_EVT, this.eventHandler);
            const result = await this.worker.sendRequest(C.HWTACACS_REQ_TYPES.START_HWTACACS, workerConfig);
            ensureCurrentStart();
            if (result.status === 'success') {
                this.runtimeStatus = { ...this.runtimeStatus, ...result.data, status: 'running' };
                return successResponse(result.data, result.msg);
            }
            await this.cleanupWorker();
            return errorResponse(result.msg);
        } catch (error) {
            await this.cleanupWorker();
            return errorResponse(`启动 HWTACACS+ 服务器失败: ${error.message}`);
        } finally {
            this.hwtacacsStarting = false;
        }
    }

    async handleStop() {
        const wasStarting = this.hwtacacsStarting;
        this.cancelPendingStart();
        if (!this.worker) {
            return wasStarting
                ? successResponse(null, 'HWTACACS+ 服务器启动已取消')
                : errorResponse('HWTACACS+ 服务器未启动');
        }
        try {
            const result = await this.worker.sendRequest(C.HWTACACS_REQ_TYPES.STOP_HWTACACS, null, {
                timeoutMs: PROTOCOL_PROCESS_TIMEOUTS.STOP
            });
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
        const worker = this.worker;
        const dispatcher = this.eventDispatcher;
        const handler = this.eventHandler;
        try {
            if (worker && handler) worker.removeEventListener(C.HWTACACS_EVT_TYPES.HWTACACS_EVT, handler);
            if (worker) await worker.terminate();
        } finally {
            dispatcher?.cleanup();
            if (this.worker === worker) {
                this.worker = null;
                this.eventDispatcher = null;
                this.eventHandler = null;
                this.runtimeStatus = { status: 'stopped', requestCount: 0, sessionCount: 0, connectionCount: 0 };
            }
        }
    }

    getHwtacacsRunning() {
        return this.worker !== null || this.hwtacacsStarting;
    }

    cancelPendingStart() {
        if (this.hwtacacsStarting) this.hwtacacsStartGeneration += 1;
    }
}

module.exports = HwtacacsApp;
