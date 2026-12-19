import { createRoutingApi } from './routing';

export function createBmpApi(request) {
    const bmp = createRoutingApi(request, 'Bmp');
    const { api, post } = bmp;
    bmp.document('TcpAoSettings');
    bmp.document('TcpMd5Settings');
    Object.assign(api, {
        getClientList: () => request('/bmp/clients'),
        getClient: clientKey => post('/monitor/client', { clientKey }),
        deleteClientData: ({ sourceId, remoteIp }) => post('/clients/remove', { sourceId, remoteIp }),
        getRouteLens: (query, routeState = 'active') => post('/lens', { query, routeState }),
        getRouteAssurance: (filters = {}) => post('/assurance', filters),
        setRouteAssuranceEnabled: (enabled, filters = {}) => post('/assurance/state', { enabled, filters }),
        getBgpSessions: client => post('/monitor/sessions', { client }),
        getBgpRoutes: (client, session, af, ribType, page, pageSize, routeState, prefixFilter) =>
            post('/monitor/sessions/routes', {
                client,
                session,
                af,
                ribType,
                page,
                pageSize,
                routeState,
                prefixFilter
            }),
        getBgpRouteDetail: (client, session, af, ribType, routeKey) =>
            post('/monitor/sessions/detail', { client, session, af, ribType, routeKey }),
        purgeStaleBgpRoutes: (client, session, af, ribType) =>
            post('/monitor/sessions/stale', { client, session, af, ribType }),
        getBgpInstances: client => post('/monitor/instances', { client }),
        getBgpInstanceRoutes: (client, instance, page, pageSize, routeState, prefixFilter) =>
            post('/monitor/instances/routes', { client, instance, page, pageSize, routeState, prefixFilter }),
        getBgpInstanceRouteDetail: (client, instance, routeKey) =>
            post('/monitor/instances/detail', { client, instance, routeKey }),
        purgeStaleBgpInstanceRoutes: (client, instance) => post('/monitor/instances/stale', { client, instance }),
        getBgpStatisticsReports: client => post('/monitor/sessions/statistics', { client }),
        getBgpInstanceStatisticsReports: client => post('/monitor/instances/statistics', { client }),
        getPersistenceStatus: () => request('/bmp/persistence'),
        getPersistenceDatabaseInfo: () => request('/bmp/database'),
        deletePersistenceDatabase: () => request('/bmp/database', 'DELETE'),
        getPersistedRoutes: (query = {}) => post('/routes/query', query)
    });
    return {
        ...bmp,
        getSampleRoutes(page, pageSize) {
            const query = new URLSearchParams({ page, pageSize });
            return request('/bmp/sample/routes?' + query);
        }
    };
}
