// Same-origin management resources. Profiles carry a per-record revision.
export function createYangApi(request) {
    const post =
        path =>
        (payload = {}) =>
            request(path, 'POST', typeof payload === 'string' ? { profileId: payload } : payload);
    const get = path => () => request(path);
    return {
        yangApi: {
            getRuntimeState: get('/yang/runtime'),
            getCompilerStatus: get('/yang/compiler'),
            listModules: post('/yang/modules'),
            importFiles: post('/yang/modules/import'),
            importDirectory: post('/yang/modules/directory'),
            getModuleSource: post('/yang/modules/source'),
            compile: post('/yang/compile'),
            getWorkspace: post('/yang/workspace'),
            clearWorkspace: post('/yang/workspace/clear'),
            getSchemaRoots: post('/yang/schema/roots'),
            getSchemaNode: post('/yang/schema/node'),
            getSchemaChildren: post('/yang/schema/children'),
            validateRpc: post('/yang/rpc/validate'),
            getDiagnostics: post('/yang/diagnostics')
        },
        netconfApi: {
            listProfiles: get('/netconf/profiles'),
            saveProfile: post('/netconf/profiles/save'),
            deleteProfile: post('/netconf/profiles/delete'),
            testConnection: post('/netconf/test'),
            connect: post('/netconf/connect'),
            disconnect: post('/netconf/disconnect'),
            getSessionState: post('/netconf/session'),
            getSubscriptions: post('/netconf/subscriptions'),
            discoverModules: post('/netconf/modules/discover'),
            downloadModules: post('/netconf/modules/download'),
            executeOperation: post('/netconf/operations'),
            sendRpc: post('/netconf/rpc'),
            cancelOperation: post('/netconf/operations/cancel'),
            saveRpcReply: post('/netconf/replies/download'),
            getNotificationSummary: get('/netconf/notifications/summary'),
            getNotificationHistory: post('/netconf/notifications/history'),
            markNotificationRead: post('/netconf/notifications/read'),
            deleteNotificationHistory: post('/netconf/notifications/delete'),
            clearNotificationHistory: post('/netconf/notifications/clear'),
            requestNotificationAction: post('/netconf/notifications/action')
        }
    };
}
