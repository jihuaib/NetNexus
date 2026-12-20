import { inject } from 'vue';
import { isRevisionConflict } from '../transport/session';
import { openGrpcMonitor } from './windows';
import { viewApi } from './viewApi';
import { pickDestination, pickProject, protoSourcePicker, tlsPicker, writeProject } from './grpcFiles';

export function useGrpcStateReader() {
    const session = inject('rustSession', null);
    if (!session) return window.grpcApi?.getRuntimeState;
    return async () => ({ status: 'success', data: await session.grpc.api.getRuntimeState() });
}

// Keep independent revisions per mounted editor. Refreshing the workspace
// catalog must not give an older draft on the compilation tab a newer revision.
function documentRevision() {
    let current;
    let pending = Promise.resolve();
    function observe(data) {
        current = data.revision;
        return data;
    }
    function edit(operation) {
        const apply = async () => {
            if (current === undefined || current === null) throw new Error('gRPC 配置尚未加载，请刷新后重试');
            try {
                return observe(await operation(current));
            } catch (error) {
                if (isRevisionConflict(error)) throw new Error('gRPC 配置已在其他窗口修改，请刷新后重试');
                throw error;
            }
        };
        pending = pending.then(apply, apply);
        return pending;
    }
    return { observe, edit, value: () => current };
}

export function useGrpc() {
    const session = inject('rustSession', null);
    if (!session) {
        return {
            grpcApi: window.grpcApi,
            windowApi: window.windowApi,
            selectExportDirectory: () => window.grpcApi.selectDirectory({ title: '选择导出目录' })
        };
    }
    const api = session.grpc.api;
    const server = documentRevision();
    const client = documentRevision();
    const proto = documentRevision();
    const picker = protoSourcePicker();
    const clientTls = tlsPicker();
    const serverTls = tlsPicker();
    const mode = () => session.status.value.mode;

    async function updateWorkspace(operation) {
        const result = await proto.edit(operation);
        picker.clear();
        return result;
    }

    const bindings = viewApi({
        ...api,
        getProtoConfig: () => api.getProtoConfig().then(proto.observe),
        selectProtoFiles: picker.selectProtoFiles,
        selectProtoDirectory: picker.selectProtoDirectory,
        clearProtos: () => updateWorkspace(revision => api.clearProtos({ revision })),
        selectDirectory: pickProject,
        selectExportDirectory: () => pickDestination(mode()),
        importProtoProject: ({ directory, name }) =>
            updateWorkspace(revision => api.importProtoProject({ name, files: directory, revision })),
        async exportProtoProject({ targetDir, name }) {
            const result = await api.exportProtoProject({ name, archive: targetDir.archive });
            return writeProject(targetDir, result);
        },
        getClientConfig: () => api.getClientConfig().then(client.observe),
        saveClientConfig: config =>
            client.edit(revision => clientTls.save({ ...config, revision }, api.saveClientConfig)),
        clientStartCall: config => api.clientStartCall({ ...config, revision: client.value() }),
        getServerConfig: () => api.getServerConfig().then(server.observe),
        saveServerConfig: config =>
            server.edit(revision => serverTls.save({ ...config, revision }, api.saveServerConfig)),
        startServer: config => api.startServer({ ...config, revision: server.value() })
    });
    const grpcApi = {
        ...bindings,
        async compileProtos(config) {
            try {
                const upload = await picker.collect(config.filePaths, config.includeDirs);
                const data = await updateWorkspace(revision => api.compileProtos({ ...config, ...upload, revision }));
                return { status: 'success', data };
            } catch (error) {
                // The original file list highlights the failing path and line.
                return { status: 'error', data: error.details || null, msg: error.message };
            }
        }
    };
    const windowApi = viewApi({ openMonitor: () => openGrpcMonitor(mode()).data });
    return { grpcApi, windowApi, clientTls, serverTls, selectExportDirectory: bindings.selectExportDirectory };
}
