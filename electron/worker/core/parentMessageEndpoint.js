const { parentPort: workerThreadParentPort } = require('node:worker_threads');
const logger = require('../../log/logger');
const { LOG_FILE_SETTINGS_MESSAGE } = require('../../log/fileLogPolicy');
const {
    PROTOCOL_PROCESS_IPC_CODEC,
    PROTOCOL_PROCESS_IPC_CODEC_ENV,
    encodeProtocolProcessMessage,
    decodeProtocolProcessMessage
} = require('./protocolProcessSerialization');

function receiveMessage(listener, message) {
    if (message?.type === LOG_FILE_SETTINGS_MESSAGE) {
        logger.setFileSettings(message.settings);
        return;
    }
    listener(message);
}

function createWorkerThreadEndpoint() {
    if (!workerThreadParentPort) {
        return null;
    }

    return {
        kind: 'worker-thread',
        on(eventName, listener) {
            if (eventName === 'message') {
                workerThreadParentPort.on(eventName, message => receiveMessage(listener, message));
            } else {
                workerThreadParentPort.on(eventName, listener);
            }
            return this;
        },
        postMessage(message) {
            workerThreadParentPort.postMessage(message);
        }
    };
}

function createUtilityProcessEndpoint() {
    const utilityParentPort = process.parentPort;
    if (!utilityParentPort || typeof utilityParentPort.on !== 'function') {
        return null;
    }

    return {
        kind: 'utility-process',
        on(eventName, listener) {
            if (eventName !== 'message') {
                utilityParentPort.on(eventName, listener);
                return this;
            }

            // Electron utility-process messages arrive as MessageEvent objects.
            utilityParentPort.on('message', event => receiveMessage(listener, event.data));
            return this;
        },
        postMessage(message) {
            utilityParentPort.postMessage(message);
        }
    };
}

function createChildProcessEndpoint() {
    if (typeof process.send !== 'function') {
        return null;
    }

    const jsonIpc = process.env[PROTOCOL_PROCESS_IPC_CODEC_ENV] === PROTOCOL_PROCESS_IPC_CODEC;

    return {
        kind: 'child-process',
        on(eventName, listener) {
            if (eventName === 'message') {
                process.on(eventName, message =>
                    receiveMessage(listener, jsonIpc ? decodeProtocolProcessMessage(message) : message)
                );
            } else {
                process.on(eventName, listener);
            }
            return this;
        },
        postMessage(message) {
            if (!process.connected) {
                throw new Error('Parent process IPC channel is closed');
            }
            process.send(jsonIpc ? encodeProtocolProcessMessage(message) : message);
        }
    };
}

function getParentMessageEndpoint() {
    return createWorkerThreadEndpoint() || createUtilityProcessEndpoint() || createChildProcessEndpoint();
}

module.exports = {
    getParentMessageEndpoint
};
