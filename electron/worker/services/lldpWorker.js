const WorkerMessageHandler = require('../core/workerMessageHandler');
const { listInterfaces, openTransport } = require('../../utils/lldp/transport');
const LldpSession = require('../../utils/lldp/session');
const { logEvent } = require('../../utils/lldp/logging');
const logger = require('../../log/logger');

const handler = new WorkerMessageHandler();
const session = new LldpSession(openTransport, Date.now, logger);
let timer;

function stop(error) {
    clearInterval(timer);
    return session.stop(error);
}

function poll() {
    try {
        session.poll();
    } catch (error) {
        handler.sendEvent('lldp:failed', stop(error.message));
    }
}

const operations = {
    listInterfaces(config) {
        if (config?.logLevel) logger.setLevel(config.logLevel);
        return listInterfaces();
    },
    start(config) {
        if (config?.logLevel) logger.setLevel(config.logLevel);
        const state = session.start(config);
        timer = setInterval(poll, 100);
        return state;
    },
    stop: () => stop(),
    getState: () => session.getState(),
    getNeighborPrefixes: ({ neighborId }) => session.getNeighborPrefixes(neighborId),
    clearNeighbors: () => session.clearNeighbors()
};

handler.init();
for (const [name, operation] of Object.entries(operations)) {
    handler.registerHandler(name, (id, data) => {
        try {
            handler.sendSuccessResponse(id, operation(data));
        } catch (error) {
            logEvent(logger, 'error', '操作失败', null, {
                operation: name,
                interfaceId: data?.interfaceId,
                error: error.message
            });
            handler.sendErrorResponse(id, error.message);
        }
    });
}

process.once('disconnect', () => stop());
process.parentPort?.once('close', () => stop());
