const { successResponse } = require('./common');

const hwtacacsPageApiScript =
    "    window.hwtacacsApi = {\n        saveConfig: config => call('hwtacacs.saveConfig', config),\n        getConfig: () => call('hwtacacs.getConfig'),\n        start: config => call('hwtacacs.start', config),\n        stop: () => call('hwtacacs.stop'),\n        getRequestList: () => call('hwtacacs.getRequestList'),\n        clearRequestHistory: () => call('hwtacacs.clearRequestHistory'),\n        getSessionList: () => call('hwtacacs.getSessionList')\n    };";

function createHwtacacsPageState(now, protocolRoot) {
    return {
        config: {
            port: 49,
            sharedSecret: 'testing123',
            rejectUnknownClients: false,
            allowUnencrypted: false,
            configFilePath: protocolRoot + '/hwtacacs.json',
            maxHistory: 500,
            idleTimeoutMs: 120000
        },
        requests: [
            {
                id: 1,
                timestamp: now,
                clientAddress: '127.0.0.1',
                clientPort: 49152,
                sessionId: 1001,
                sequence: 1,
                typeName: 'Authentication',
                userName: 'demo',
                status: 'accepted',
                responseStatus: 'PASS',
                message: 'Authentication passed',
                arguments: []
            }
        ],
        sessions: [
            {
                key: '127.0.0.1:42',
                userName: 'demo',
                taskId: '42',
                clientAddress: '127.0.0.1',
                clientPort: 49152,
                remoteAddress: '192.0.2.10',
                port: 'vty0',
                service: 'shell',
                command: 'display version',
                lastStatusText: 'Start',
                startedAt: now,
                lastUpdateAt: now,
                arguments: ['service=shell', 'task_id=42']
            }
        ],
        running: false
    };
}

function emit(controller, type, data, stats) {
    controller.emitEvent('hwtacacs:event', successResponse({ type, data, ...(stats ? { stats } : {}) }));
}

function statusData(state) {
    const last = state.requests[0];
    return {
        status: state.running ? 'running' : 'stopped',
        port: state.config.port,
        port6: null,
        requestCount: state.requests.length,
        sessionCount: state.sessions.length,
        connectionCount: 0,
        lastRequestAt: last?.timestamp || '-',
        lastClient: last?.clientAddress || '-'
    };
}

function handlePageCall(controller, method, args) {
    const state = controller.state.hwtacacs;
    if (method === 'hwtacacs.getConfig')
        return successResponse({ ...state.config, runtimeStatus: statusData(state) }, '配置获取成功');
    if (method === 'hwtacacs.saveConfig') {
        state.config = { ...state.config, ...args[0] };
        return successResponse(null, '配置保存成功');
    }
    if (method === 'hwtacacs.start') {
        state.config = { ...state.config, ...args[0] };
        state.running = true;
        const data = statusData(state);
        emit(controller, 2, data);
        return successResponse(data, 'HWTACACS+服务器启动成功');
    }
    if (method === 'hwtacacs.stop') {
        state.running = false;
        state.requests = [];
        state.sessions = [];
        emit(controller, 2, statusData(state));
        emit(controller, 4, { sessions: [], sessionCount: 0 });
        return successResponse(null, 'HWTACACS+服务器已停止');
    }
    if (method === 'hwtacacs.getRequestList') return successResponse(state.requests);
    if (method === 'hwtacacs.clearRequestHistory') {
        state.requests = [];
        emit(controller, 3, null, statusData(state));
        return successResponse(null, '请求日志已清空');
    }
    if (method === 'hwtacacs.getSessionList') return successResponse(state.sessions);
    return successResponse(null);
}

module.exports = { createHwtacacsPageState, handlePageCall, hwtacacsPageApiScript };
