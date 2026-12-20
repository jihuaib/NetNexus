const { test, expect, host } = require('./server');
const { startBgp, routes } = require('./bgp');
const LARGE_ROUTE_COUNT = Number(process.env.BGP_MVPN_LARGE_ROUTES || 5000);
const INCREMENTAL_ROUTE_COUNT = 5;
const PAGE_SIZE = 25;
const MVPN_ROUTE_TYPE = 5;
const MVPN_NLRI_WIRE_LENGTH = 20;
const MVPN_ROUTES_PER_FULL_PACKET = 201;
const MVPN_FULL_PACKET_LENGTH = 4077;
function ipv4FromBuffer(buffer, offset) {
    return Array.from(buffer.subarray(offset, offset + 4)).join('.');
}

function decodeRd(buffer) {
    const type = buffer.readUInt16BE(0);
    if (type === 1) {
        return `${ipv4FromBuffer(buffer, 2)}:${buffer.readUInt16BE(6)}`;
    }
    if (type === 2) {
        return `${buffer.readUInt32BE(2)}:${buffer.readUInt16BE(6)}`;
    }
    return `${buffer.readUInt16BE(2)}:${buffer.readUInt32BE(4)}`;
}

function decodeSourceActiveNlri(nlri) {
    expect(nlri.routeType).toBe(MVPN_ROUTE_TYPE);
    expect(nlri.nlriLength).toBe(MVPN_NLRI_WIRE_LENGTH - 2);

    const value = Buffer.from(nlri.rawNlri, 'hex');
    expect(value).toHaveLength(MVPN_NLRI_WIRE_LENGTH - 2);
    expect(value[8]).toBe(32);
    expect(value[13]).toBe(32);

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

function normalizeCellText(value) {
    return String(value || '')
        .trim()
        .replace(/\s+/g, ' ');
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

function routeConfig({ count, groupIp, rt = '65000:100' }) {
    return {
        addressFamily: 6,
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

function expectedRendererCells(route) {
    return [route.rd, route.rt ? `rt:${route.rt}` : '—', route.asPath || '—', route.sourceIp, route.groupIp].map(
        normalizeCellText
    );
}

async function readRendererRows(table) {
    const headers = await table.locator('.nn-table-thead .nn-table-cell').allTextContents();
    const indices = ['RD', 'Extended Community', 'AS 路径', 'Source IP', 'Group IP'].map(title =>
        headers.findIndex(header => normalizeCellText(header) === title)
    );
    expect(indices.every(index => index >= 0)).toBe(true);
    return table.locator('.nn-table-tbody > .nn-table-row').evaluateAll(
        (rows, indices) =>
            rows.map(row => {
                const cells = row.querySelectorAll(':scope > .nn-table-cell');
                return indices.map(index =>
                    String(cells[index].innerText || '')
                        .trim()
                        .replace(/\s+/g, ' ')
                );
            }),
        indices
    );
}

async function assertRendererPage(page, app, routes) {
    await app.goto('bgp/route-ipv4-mvpn');
    const routePage = page.getByTestId('bgp-route-ipv4-mvpn-page');
    await expect(routePage).toBeVisible();
    await routePage.locator('.mvpn-route-tabs').getByText('Source Active A-D (Type 5)', { exact: true }).click();

    const table = page.getByTestId(`bgp-ipv4-mvpn-route-table-${MVPN_ROUTE_TYPE}`);
    await expect(table.getByText(`共 ${routes.length} 条，每页 ${PAGE_SIZE} 条`)).toBeVisible({ timeout: 30000 });
    const lastPage = Math.ceil(routes.length / PAGE_SIZE);
    const rows = table.locator('.nn-table-tbody > .nn-table-row');
    const pagination = lastPage > 1 ? table.getByRole('navigation', { name: '表格分页' }) : null;
    const quickJumper = pagination ? pagination.getByRole('spinbutton', { name: '跳转页码' }) : null;

    for (let currentPage = 1; currentPage <= lastPage; currentPage += 1) {
        const expectedRows = routes
            .slice((currentPage - 1) * PAGE_SIZE, currentPage * PAGE_SIZE)
            .map(expectedRendererCells);
        if (currentPage > 1) {
            await quickJumper.fill(String(currentPage));
            await quickJumper.press('Enter');
        }
        await expect(rows).toHaveCount(expectedRows.length, { timeout: 30000 });
        await expect(rows.first().getByText(expectedRows[0][4], { exact: true })).toBeVisible({ timeout: 30000 });
        expect(await readRendererRows(table), `MVPN renderer page ${currentPage}`).toEqual(expectedRows);
    }
}

for (const incremental of [true, false]) {
    test(
        incremental
            ? 'IPv4 MVPN five incremental updates match SQLite and renderer'
            : 'IPv4 MVPN 5000 routes match receiver, SQLite and all renderer pages',
        async ({ page, app }) => {
            test.setTimeout(incremental ? 60000 : 180000);
            const n = await startBgp(app, [6]);
            await app.api('bgp/peers/ipv4', 'POST', {
                peerIp: host,
                peerAs: 65000,
                holdTime: 90,
                openCap: [1, 2, 65],
                addressFamily: [6]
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
                'ipv4-mvpn'
            );
            await expect.poll(() => peer.events.map(e => e.event)).toContain('established');
            const updates = () =>
                peer.events.filter(
                    e => e.event === 'received-update' && e.mpReach?.safi === 5 && e.mpReach.nlriCount > 0
                );
            const total = incremental ? INCREMENTAL_ROUTE_COUNT : LARGE_ROUTE_COUNT;
            const count = incremental ? 1 : total;
            for (let i = 0; i < total; i += count) {
                await app.api(
                    'bgp/routes/Ipv4Mvpn/announce',
                    'POST',
                    routeConfig({ count, groupIp: incremental ? '239.20.0.' + (i + 1) : '239.10.0.1', rt: '' })
                );
                await expect
                    .poll(() => updates().reduce((n, u) => n + u.mpReach.nlriCount, 0), { timeout: 60000 })
                    .toBe(i + count);
            }
            const received = updates();
            expect(received.every(u => u.valid && u.length <= 4096 && u.mpReach.afi === 1)).toBe(true);
            expect(received.map(u => u.mpReach.nlriCount)).toEqual(
                expectedPacketCounts(total, incremental ? 1 : MVPN_ROUTES_PER_FULL_PACKET)
            );
            for (const packet of received) {
                if (packet.mpReach.nlriCount === MVPN_ROUTES_PER_FULL_PACKET)
                    expect(packet.length).toBe(MVPN_FULL_PACKET_LENGTH);
            }
            const snapshot = await routes(app, 6, total);
            expect(snapshot.total).toBe(total);
            assertWirePageParity(received, snapshot.list);
            await assertRendererPage(page, app, snapshot.list);
        }
    );
}
