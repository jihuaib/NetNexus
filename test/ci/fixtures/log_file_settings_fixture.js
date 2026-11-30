const logger = require('../../../electron/log/logger');
const { getParentMessageEndpoint } = require('../../../electron/worker/core/parentMessageEndpoint');
const ProtocolProcessWithPromise = require('../../../electron/worker/core/protocolProcessWithPromise');

const endpoint = getParentMessageEndpoint();
let nested = null;

endpoint.on('message', async ({ messageId, op }) => {
    let data;
    if (op === 'settings') {
        data = logger.getFileSettings();
    } else if (op === 'start-nested') {
        nested = new ProtocolProcessWithPromise(__filename, {
            utilityProcess: null,
            serviceName: 'netnexus.protocol.log-settings-nested'
        }).createLongRunningProcess();
        data = (await nested.sendRequest('settings')).data;
    } else if (op === 'nested-settings') {
        data = (await nested.sendRequest('settings')).data;
    } else if (op === 'close-nested') {
        await nested?.terminate();
        nested = null;
        data = true;
    } else {
        endpoint.postMessage({ messageId, status: 'error', msg: `Unexpected operation ${op}` });
        return;
    }
    endpoint.postMessage({ messageId, status: 'success', data });
});

if (endpoint.kind === 'child-process') {
    process.on('disconnect', async () => {
        await nested?.terminate();
        process.exit(0);
    });
}
