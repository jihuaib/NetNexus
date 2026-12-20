import { GRPC_RESYNC_EVENT, GRPC_RUNTIME_CHANGED_EVENT, GRPC_SUB_EVT_TYPES } from '../const/grpcConst';
import EventBus from '../utils/eventBus';

export function createGrpc(request, onStop) {
    const get = path => () => request('/grpc/' + path);
    const post =
        path =>
        (payload = {}) =>
            request('/grpc/' + path, 'POST', payload);
    const put = path => payload => request('/grpc/' + path, 'PUT', payload);
    const getRuntimeState = get('runtime');
    let runtime;
    let generation = 0;

    function updateRuntime(state) {
        const stopped = (runtime?.running && !state.running) || (runtime?.serverRunning && !state.serverRunning);
        runtime = state;
        generation++;
        EventBus.emit(GRPC_RUNTIME_CHANGED_EVENT, state);
        if (stopped) onStop();
    }

    // The socket is subscribed before HTTP snapshots. Never replace a more
    // recent start/stop event with a response that was already in flight.
    async function snapshot() {
        return { generation, state: await getRuntimeState() };
    }

    function resync(result) {
        const reconnect = Boolean(runtime);
        if (result.generation === generation) updateRuntime(result.state);
        if (reconnect) EventBus.emit(GRPC_RESYNC_EVENT, runtime);
    }

    function handleEvent(frame) {
        if (frame.type === GRPC_RUNTIME_CHANGED_EVENT) {
            updateRuntime(frame.data);
        } else if (frame.type === 'grpc:event') {
            const event = frame.data;
            if (event.type === GRPC_SUB_EVT_TYPES.SERVER_STATUS) {
                const serverRunning = event.data?.status === 'running';
                if (runtime) updateRuntime({ ...runtime, serverRunning });
                else if (!serverRunning) onStop();
            }
            EventBus.emit('grpc:event', { status: 'success', data: event });
        }
    }

    return {
        snapshot,
        handleEvent,
        resync,
        reset() {
            generation++;
            runtime = null;
            EventBus.emit(GRPC_RUNTIME_CHANGED_EVENT, { running: false });
        },
        api: {
            getRuntimeState,
            startRuntime: () => put('runtime')({}),
            stopRuntime: () => request('/grpc/runtime', 'DELETE'),
            getProtoConfig: get('proto/config'),
            getProtoCatalog: get('proto/catalog'),
            compileProtos: post('proto/compile'),
            clearProtos: post('proto/clear'),
            getProtoTreeChildren: parentKey => post('proto/tree/children')({ parentKey }),
            getProtoNode: key => post('proto/tree/node')({ key }),
            getMessageTemplate: typeName => post('proto/template')({ typeName }),
            listProtoProjects: get('proto/projects'),
            saveProtoProject: post('proto/projects/save'),
            importProtoProject: post('proto/projects/import'),
            exportProtoProject: post('proto/projects/export'),
            removeProtoProject: post('proto/projects/remove'),
            getServerConfig: get('server/config'),
            saveServerConfig: put('server/config'),
            getServerStatus: get('server/status'),
            startServer: post('server/start'),
            stopServer: post('server/stop'),
            getStreamList: get('streams'),
            sendStreamMessage: post('streams/send'),
            closeStream: post('streams/close'),
            getClientConfig: get('client/config'),
            saveClientConfig: put('client/config'),
            getClientCallList: get('client/calls'),
            clientStartCall: post('client/calls/start'),
            clientSendMessage: post('client/calls/send'),
            clientEndCall: post('client/calls/end'),
            clientCancelCall: post('client/calls/cancel'),
            getMessageList: post('messages/list'),
            getMessageDetail: id => post('messages/detail')({ id }),
            clearMessageHistory: post('messages/clear')
        }
    };
}
