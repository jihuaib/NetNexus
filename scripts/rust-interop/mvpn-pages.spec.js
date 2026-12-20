// Exercise the original type-filtered 25-row HTTP pages in addition to the
// renderer test. The receiver and the API are checked independently.
const { test, expect, host, port } = require('../rust-e2e/server');
const BgpConst = require('../../electron/const/bgpConst');
const LARGE_ROUTE_COUNT = Number(process.env.BGP_MVPN_LARGE_ROUTES || 5000);
const INCREMENTAL_ROUTE_COUNT = 5;
const PAGE_SIZE = 25;
const MVPN_ROUTE_TYPE = BgpConst.BGP_MVPN_ROUTE_TYPE.SOURCE_ACTIVE_AD;
const MVPN_NLRI_WIRE_LENGTH = 20;
const MVPN_ROUTES_PER_FULL_PACKET = 201;
const MVPN_FULL_PACKET_LENGTH = 4077;
const OPEN_CAPABILITIES = [
    BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS,
    BgpConst.BGP_OPEN_CAP_CODE.ROUTE_REFRESH,
    BgpConst.BGP_OPEN_CAP_CODE.FOUR_OCTET_AS
];

function ipv4FromBuffer(buffer, offset) {
    return Array.from(buffer.subarray(offset, offset + 4)).join('.');
}

function decodeRd(buffer) {
    const type = buffer.readUInt16BE(0);
    if (type === BgpConst.RD_TYPE.IP) {
        return `${ipv4FromBuffer(buffer, 2)}:${buffer.readUInt16BE(6)}`;
    }
    if (type === BgpConst.RD_TYPE.AS4) {
        return `${buffer.readUInt32BE(2)}:${buffer.readUInt16BE(6)}`;
    }
    return `${buffer.readUInt16BE(2)}:${buffer.readUInt32BE(4)}`;
}

function decodeSourceActiveNlri(nlri) {
    expect(nlri.routeType).toBe(MVPN_ROUTE_TYPE);
    expect(nlri.nlriLength).toBe(MVPN_NLRI_WIRE_LENGTH - 2);

    const value = Buffer.from(nlri.rawNlri, 'hex');
    expect(value).toHaveLength(MVPN_NLRI_WIRE_LENGTH - 2);
    expect(value[8]).toBe(BgpConst.IP_HOST_LEN);
    expect(value[13]).toBe(BgpConst.IP_HOST_LEN);

    return {
        routeType: nlri.routeType,
        rd: decodeRd(value.subarray(0, 8)),
        sourceIp: ipv4FromBuffer(value, 9),
        groupIp: ipv4FromBuffer(value, 14)
    };
}

function normalizePageRoute(route) {
    return {
        routeType: Number(route.routeType),
        rd: route.rd,
        sourceIp: route.sourceIp,
        groupIp: route.groupIp
    };
}

function sortedRouteKeys(routes) {
    return routes.map(route => JSON.stringify(route)).sort();
}

function expectedPacketCounts(total, routesPerFullPacket) {
    const counts = [];
    let remaining = total;
    while (remaining > 0) {
        const count = Math.min(remaining, routesPerFullPacket);
        counts.push(count);
        remaining -= count;
    }
    return counts;
}

function familyUpdates(updates) {
    return updates.filter(
        update =>
            update.valid &&
            update.mpReach?.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 &&
            update.mpReach?.safi === BgpConst.BGP_SAFI_TYPE.SAFI_MVPN &&
            update.mpReach.nlriCount > 0
    );
}

function routeConfig({ count, groupIp, rt = '65000:100' }) {
    return {
        addressFamily: BgpConst.BGP_ADDR_FAMILY.IPV4_MVPN,
        routeType: MVPN_ROUTE_TYPE,
        rd: '65000:100',
        rt,
        sourceIp: '198.51.100.10',
        groupIp,
        originatingRouterIp: '192.0.2.10',
        sourceAs: '65000',
        count: String(count),
        randomAsPathEnabled: false,
        asMin: 64512,
        asMax: 65534,
        asPathMinLength: 1,
        asPathMaxLength: 5
    };
}

function assertWirePageParity(updates, pageRoutes) {
    const wireRoutes = updates.flatMap(update => update.mpReach.nlri).map(decodeSourceActiveNlri);
    expect(wireRoutes).toHaveLength(pageRoutes.length);
    expect(sortedRouteKeys(wireRoutes)).toEqual(sortedRouteKeys(pageRoutes.map(normalizePageRoute)));
}

const addressFamily = BgpConst.BGP_ADDR_FAMILY.IPV4_MVPN;

async function start(app) {
    const bgpPort = await port();
    const saved = await app.config('bgp', {
        localAs: '65000',
        routerId: '192.0.2.10',
        port: String(bgpPort),
        addressFamily: [addressFamily]
    });
    expect((await app.api('bgp/runtime', 'PUT', { running: true, revision: saved.revision })).running).toBe(true);
    await app.api('bgp/peers/ipv4', 'POST', {
        peerIp: host,
        peerAs: '65000',
        holdTime: '90',
        openCap: OPEN_CAPABILITIES,
        addressFamily: [addressFamily],
        role: '',
        openCapCustom: ''
    });
    const peer = app.peer(
        'bgp',
        '--host',
        host,
        '--port',
        bgpPort,
        '--local-as',
        65000,
        '--router-id',
        '192.0.2.20',
        '--hold-time',
        90,
        '--address-family',
        'ipv4-mvpn'
    );
    await expect.poll(() => peer.events.map(e => e.event)).toContain('established');
    await expect
        .poll(async () => (await app.api('bgp/peers'))[addressFamily]?.find(p => p.peerIp === host)?.peerState, {
            timeout: 10000
        })
        .toBe('Established');
    return () => familyUpdates(peer.events.filter(e => e.event === 'received-update'));
}

async function fetchAllRoutes(app) {
    const routes = [];
    let page = 1;
    let total;
    do {
        const result = await app.api('bgp/routes/query', 'POST', {
            addressFamily,
            page,
            pageSize: PAGE_SIZE,
            options: { routeType: MVPN_ROUTE_TYPE }
        });
        total = Number(result.total);
        expect(result.list.length).toBe(Math.min(PAGE_SIZE, total - routes.length));
        routes.push(...result.list);
        page += 1;
    } while (routes.length < total);
    return { routes, total };
}

test('MVPN full packets and every filtered API page match the peer', async ({ app }) => {
    test.setTimeout(180000);
    const updates = await start(app);
    await app.api(
        'bgp/routes/Ipv4Mvpn/announce',
        'POST',
        routeConfig({ count: LARGE_ROUTE_COUNT, groupIp: '239.10.0.1', rt: '' })
    );
    await expect
        .poll(() => updates().reduce((sum, u) => sum + u.mpReach.nlriCount, 0), { timeout: 60000 })
        .toBeGreaterThanOrEqual(LARGE_ROUTE_COUNT);
    const mvpnUpdates = updates();
    const pageSnapshot = await fetchAllRoutes(app);
    expect(pageSnapshot.total).toBe(LARGE_ROUTE_COUNT);
    expect(mvpnUpdates.length).toBeGreaterThan(1);
    const packetCounts = mvpnUpdates.map(update => update.mpReach.nlriCount);
    expect(packetCounts).toEqual(expectedPacketCounts(LARGE_ROUTE_COUNT, MVPN_ROUTES_PER_FULL_PACKET));
    for (const update of mvpnUpdates) {
        expect(update.valid).toBe(true);
        expect(update.length).toBeLessThanOrEqual(BgpConst.BGP_MAX_PKT_SIZE);
        if (update.mpReach.nlriCount === MVPN_ROUTES_PER_FULL_PACKET) {
            expect(update.length).toBe(MVPN_FULL_PACKET_LENGTH);
        }
    }
    const fullUpdates = mvpnUpdates.filter(update => update.length + MVPN_NLRI_WIRE_LENGTH > BgpConst.BGP_MAX_PKT_SIZE);
    expect(fullUpdates.length).toBeGreaterThan(1);

    assertWirePageParity(mvpnUpdates, pageSnapshot.routes);
});

test('MVPN five back-to-back single updates remain separate with no wait between generations', async ({ app }) => {
    test.setTimeout(60000);
    const updates = await start(app);
    for (let index = 0; index < INCREMENTAL_ROUTE_COUNT; index += 1) {
        await app.api(
            'bgp/routes/Ipv4Mvpn/announce',
            'POST',
            routeConfig({ count: 1, groupIp: '239.20.0.' + (index + 1), rt: '' })
        );
    }
    await expect.poll(() => updates().length, { timeout: 20000 }).toBeGreaterThanOrEqual(INCREMENTAL_ROUTE_COUNT);
    const mvpnUpdates = updates();
    const pageSnapshot = await fetchAllRoutes(app);
    expect(mvpnUpdates).toHaveLength(INCREMENTAL_ROUTE_COUNT);
    expect(mvpnUpdates.map(update => update.mpReach.nlriCount)).toEqual(Array(INCREMENTAL_ROUTE_COUNT).fill(1));
    expect(pageSnapshot.total).toBe(INCREMENTAL_ROUTE_COUNT);
    assertWirePageParity(mvpnUpdates, pageSnapshot.routes);
});
