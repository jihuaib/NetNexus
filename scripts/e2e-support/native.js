const { successResponse } = require('./common');

const nativePageApiScript = `
    window.nativeApi = {
        getNetworkInfo: () => call('native.getNetworkInfo'),
        manageNetwork: config => call('native.manageNetwork', config),
        getVlanInterfaces: () => call('native.getVlanInterfaces'),
        createVlanInterface: config => call('native.createVlanInterface', config),
        deleteVlanInterface: config => call('native.deleteVlanInterface', config),
        getRoutes: () => call('native.getRoutes'),
        manageRoute: config => call('native.manageRoute', config),
        getListeningPorts: () => call('native.getListeningPorts'),
        killProcess: pid => call('native.killProcess', pid)
    };`;

function handlePageCall(controller, method, args) {
    const vlan = controller.state.native.vlan;
    if (method === 'native.getVlanInterfaces') return successResponse(vlan);
    if (method === 'native.createVlanInterface') {
        const [{ parent, vlanId, ipv4, ipv6 }] = args;
        const name = parent + '.' + vlanId;
        vlan.interfaces.push({ name, parent, vlanId, isUp: true, addresses: [ipv4, ipv6].filter(Boolean) });
        return successResponse({ name });
    }
    if (method === 'native.deleteVlanInterface') {
        const [{ name, parent, vlanId }] = args;
        vlan.interfaces = vlan.interfaces.filter(
            row => row.name !== name || row.parent !== parent || row.vlanId !== vlanId
        );
        return successResponse();
    }
    if (method === 'native.getListeningPorts') {
        return successResponse([
            {
                protocol: 'TCP',
                address: '127.0.0.1',
                port: 3000,
                remoteAddress: '-',
                remotePort: '-',
                state: 'LISTENING',
                pid: 4242,
                process: 'node'
            }
        ]);
    }
    if (method === 'native.getNetworkInfo') {
        return successResponse([
            {
                name: 'e2e0',
                displayName: 'NetNexus E2E Interface',
                isUp: true,
                mac: '02:00:00:00:00:01',
                addresses: [
                    { family: 'IPv4', address: '10.0.0.10', netmask: '255.255.255.0' },
                    { family: 'IPv6', address: '2001:db8::10', prefixLength: 64 }
                ]
            },
            {
                name: 'e2e1',
                displayName: 'No MAC Interface',
                isUp: true,
                mac: '',
                addresses: []
            }
        ]);
    }
    if (method === 'native.getRoutes') {
        return successResponse([
            {
                id: 'e2e-route-v4-default',
                family: 'IPv4',
                destinationPrefix: '0.0.0.0/0',
                rawDestination: '0.0.0.0/0',
                gateway: '10.0.0.1',
                interfaceName: 'e2e0',
                interfaceIndex: 1,
                metric: 10,
                protocol: 'E2E',
                state: 'Active',
                flags: ''
            },
            {
                id: 'e2e-route-v6-prefix',
                family: 'IPv6',
                destinationPrefix: '2001:db8::/64',
                rawDestination: '2001:db8::/64',
                gateway: 'fe80::1',
                interfaceName: 'e2e0',
                interfaceIndex: 1,
                metric: 20,
                protocol: 'E2E',
                state: 'Active',
                flags: ''
            }
        ]);
    }
    if (method === 'native.manageRoute') {
        return successResponse(null);
    }
    return successResponse(null);
}

module.exports = {
    handlePageCall,
    nativePageApiScript
};
