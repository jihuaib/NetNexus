import { createRoutingApi } from './routing';

const FIRST_PAGE = 1;
const DEFAULT_ROUTE_PAGE_SIZE = 25;

const families = [
    'Vpnv4',
    'Vpnv6',
    'Evpn',
    'LinkState',
    'LinkStateVpn',
    'Ipv4Multicast',
    'Ipv6Multicast',
    'Ipv4Unreachability',
    'Ipv6Unreachability',
    'Ipv4Mdt',
    'Ipv4SrPolicy',
    'Ipv6SrPolicy',
    'Ipv4Qp',
    'Ipv6Qp',
    'Ipv4Mvpn',
    'Ipv6Mvpn'
];

export function createBgpApi(request) {
    const bgp = createRoutingApi(request, 'Bgp');
    const { api, post } = bgp;
    for (const name of ['Ipv4Peer', 'Ipv6Peer', 'Ipv4UNCRoute', 'Ipv6UNCRoute', 'Ipv4LabelRoute']) {
        bgp.document(name + 'Config');
    }
    for (const family of families) bgp.document(family + 'RouteConfig');
    for (const family of ['Ipv4', 'Ipv6', ...families]) {
        api['generate' + family + 'Routes'] = config => post('/routes/' + family + '/announce', config);
        api['delete' + family + 'Routes'] = config => post('/routes/' + family + '/withdraw', config);
    }
    Object.assign(api, {
        getInstanceInfo: () => request('/bgp/instances'),
        getPeerInfo: () => request('/bgp/peers'),
        configIpv4Peer: config => post('/peers/ipv4', config),
        configIpv6Peer: config => post('/peers/ipv6', config),
        deletePeer: peer => post('/peers/remove', peer),
        sendRawPacket: packet => post('/peers/packet', packet),
        getRouteDatabaseInfo: () => request('/bgp/database'),
        deleteRouteDatabase: () => request('/bgp/database', 'DELETE'),
        getRouteGroupStates: () => request('/bgp/groups'),
        withdrawRouteGroup: group => post('/groups/withdraw', group),
        // The editable workspace owns only locally originated routes. Received paths can
        // have exactly the same NLRI and path ID, and require an explicit peer selection.
        getRoutes: (addressFamily, page = FIRST_PAGE, pageSize = DEFAULT_ROUTE_PAGE_SIZE, options = {}) =>
            post('/routes/query', { addressFamily, page, pageSize, options: { peerIp: '', ...options } }),
        getRouteDetail: (addressFamily, route) =>
            post('/routes/detail', { addressFamily, route: { peerIp: '', ...route } }),
        deleteAllRoutesByFamily: (addressFamily, options = {}) => post('/routes/clear', { addressFamily, options }),
        getDefaultMrtFiles: () => request('/bgp/mrt/samples'),
        importRouteViewsData(file, limit, addressFamily) {
            if (typeof Blob !== 'undefined' && file instanceof Blob) {
                const query = new URLSearchParams({ addressFamily });
                if (limit !== undefined && limit !== null) query.set('limit', limit);
                return request('/bgp/mrt/stream?' + query, 'POST', file, {
                    'Content-Type': 'application/octet-stream'
                });
            }
            return post('/mrt/import', { file, limit, addressFamily });
        },
        exportMrt: options => post('/mrt/export', options)
    });
    return bgp;
}
