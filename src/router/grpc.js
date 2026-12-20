const GrpcMain = () => import('../view/grpc/GrpcMain.vue');
const GrpcProto = () => import('../view/grpc/GrpcProto.vue');
const GrpcWorkspace = () => import('../view/grpc/GrpcWorkspace.vue');
const GrpcMessageLog = () => import('../view/grpc/GrpcMessageLog.vue');

export const grpcMonitor = {
    path: 'grpc-message-log',
    name: 'GrpcMessageLogMonitor',
    component: GrpcMessageLog,
    meta: {
        monitorWindow: true,
        windowTitle: 'gRPC 消息监控 - NetNexus',
        monitorTestId: 'grpc-monitor-shell'
    }
};

export const grpcModule = {
    path: '/grpc',
    name: 'GrpcMain',
    component: GrpcMain,
    meta: { keepAlive: true },
    redirect: '/grpc/grpc-proto',
    children: [
        {
            path: 'grpc-proto',
            name: 'GrpcProto',
            component: GrpcProto,
            meta: { keepAlive: true }
        },
        {
            path: 'grpc-workspace',
            name: 'GrpcWorkspace',
            component: GrpcWorkspace,
            meta: { keepAlive: true }
        },
        {
            path: 'grpc-server',
            redirect: '/grpc/grpc-workspace'
        },
        {
            path: 'grpc-client',
            redirect: '/grpc/grpc-workspace'
        }
    ]
};
