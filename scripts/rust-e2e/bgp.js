const { port, host, expect } = require('./server');

async function startBgp(app, addressFamily) {
    const n = await port();
    const saved = await app.config('bgp', { localAs: '65000', routerId: '192.0.2.1', port: String(n), addressFamily });
    const state = await app.api('bgp/runtime', 'PUT', { running: true, revision: saved.revision });
    expect(state.running).toBe(true);
    return n;
}

async function routes(app, addressFamily, pageSize = 25) {
    return app.api('bgp/routes/query', 'POST', { addressFamily, page: 1, pageSize, options: { peerIp: '' } });
}

async function waitForRoutes(app, family, count) {
    let snapshot;
    await expect
        .poll(async () => {
            snapshot = await routes(app, family);
            return snapshot.total;
        })
        .toBe(count);
    return snapshot;
}

async function addPathPeer(app) {
    const n = await startBgp(app, [1]);
    await app.api('bgp/peers/ipv4', 'POST', {
        peerIp: host,
        peerAs: '65000',
        holdTime: '90',
        openCap: [1, 2, 65, 69],
        addressFamily: [1],
        addressFamilyConfig: { 1: { sendAddPath: true } }
    });
    const peer = app.peer(
        'bgp',
        '--host',
        host,
        '--port',
        n,
        '--local-as',
        65000,
        '--address-family',
        'ipv4-unc',
        '--add-path-address-family',
        'ipv4-unc'
    );
    await expect.poll(() => peer.events.map(e => e.event)).toContain('established');
    return async predicate => {
        const updates = () => peer.events.filter(e => e.event === 'received-update');
        await expect.poll(() => predicate(updates())).toBe(true);
        return updates();
    };
}
module.exports = { startBgp, routes, waitForRoutes, addPathPeer };
