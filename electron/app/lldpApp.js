const { successResponse, errorResponse } = require('../utils/responseUtils');
const { resolveWorkerPath } = require('../worker/core/workerPathResolver');
const ProtocolProcessWithPromise = require('../worker/core/protocolProcessWithPromise');
const { PROTOCOL_PROCESS_SERVICES } = require('../worker/core/protocolProcessServices');
const logger = require('../log/logger');

class LldpApp {
    constructor(ipc, primaryWebContents) {
        this.worker = null;
        this.state = { running: false, config: null, neighbors: [], txCount: 0, rxCount: 0, error: '' };
        const operations = {
            listInterfaces: () => this.listInterfaces(),
            start: config => this.start(config),
            stop: () => this.handleStopLldp(),
            getState: () => this.requestState('getState'),
            clearNeighbors: () => this.requestState('clearNeighbors')
        };
        for (const [name, operation] of Object.entries(operations)) {
            ipc.handle('lldp:' + name, async (event, config) => {
                if (event.sender !== primaryWebContents) return errorResponse('请从主窗口操作 LLDP');
                try {
                    return successResponse(await operation(config));
                } catch (error) {
                    return errorResponse(error.message);
                }
            });
        }
    }

    createWorker() {
        return new ProtocolProcessWithPromise(resolveWorkerPath('services/lldpWorker.js'), {
            serviceName: PROTOCOL_PROCESS_SERVICES.LLDP,
            defaultTimeoutMs: 15000,
            onExit: (code, worker) => {
                if (this.worker !== worker) return;
                this.worker = null;
                this.state = { ...this.state, running: false, neighbors: [], error: 'LLDP 进程退出，退出码 ' + code };
            }
        }).createLongRunningProcess();
    }

    async listInterfaces() {
        // A one-shot process isolates native library loading even before the user selects a device.
        const worker = this.createWorker();
        try {
            return (await worker.sendRequest('listInterfaces')).data;
        } finally {
            await worker.terminate();
        }
    }

    getLldpRunning() {
        return Boolean(this.worker);
    }

    async start(config) {
        if (this.worker) throw new Error('LLDP 已在运行');
        const worker = this.createWorker();
        this.worker = worker;
        worker.addEventListener('lldp:failed', state => {
            if (worker !== this.worker) return;
            this.state = state;
            this.worker = null;
            worker.terminate().catch(error => logger.warn('LLDP 进程关闭失败', error));
        });
        try {
            return await this.requestState('start', { ...config, logLevel: this.logLevel });
        } catch (error) {
            if (this.worker === worker) this.worker = null;
            await worker.terminate();
            throw error;
        }
    }

    async requestState(op, config) {
        const worker = this.worker;
        if (worker) {
            const result = await worker.sendRequest(op, config);
            if (worker === this.worker) this.state = result.data;
        }
        return this.state;
    }

    async handleStopLldp() {
        const worker = this.worker;
        if (!worker) return this.state;
        try {
            return await this.requestState('stop');
        } finally {
            if (this.worker === worker) {
                this.worker = null;
                this.state = { ...this.state, running: false, neighbors: [] };
            }
            await worker.terminate();
        }
    }
}

module.exports = LldpApp;
