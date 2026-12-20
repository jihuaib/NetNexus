const net = require('node:net');
const { once } = require('node:events');
const ipaddr = require('ipaddr.js');
const { test, expect, host, port } = require('../rust-e2e/server');
const { startGoBgpTool } = require('../e2e-support/gobgp-tool');
const { parseBgpPacket } = require('../../electron/utils/bgp/bgpPacketParser');
const BgpConst = require('../../electron/const/bgpConst');
const attributeRegistry = require('../../shared/bgpAttributes.json');

const ADDRESS_FAMILIES = [
    {
        name: 'IPv4 Unicast',
        addressFamily: BgpConst.BGP_ADDR_FAMILY.IPV4_UNC,
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV4,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_UNICAST,
        pageRoute: '/#/bgp/route-ipv4',
        pageTestId: 'bgp-route-ipv4-page',
        tableTestId: 'bgp-ipv4-route-table',
        fullPacketNlri: 809,
        fullPacketLength: 4096
    },
    {
        name: 'IPv6 Unicast',
        addressFamily: BgpConst.BGP_ADDR_FAMILY.IPV6_UNC,
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV6,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_UNICAST,
        pageRoute: '/#/bgp/route-ipv6',
        pageTestId: 'bgp-route-ipv6-page',
        tableTestId: 'bgp-ipv6-route-table',
        fullPacketNlri: 236,
        fullPacketLength: 4081
    },
    {
        name: 'IPv4 Labeled-Unicast',
        addressFamily: BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST,
        afi: BgpConst.BGP_AFI_TYPE.AFI_IPV4,
        safi: BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST,
        pageRoute: '/#/bgp/route-ipv4-label',
        pageTestId: 'bgp-route-ipv4-label-page',
        tableTestId: 'bgp-ipv4-label-route-table',
        fullPacketNlri: 504,
        fullPacketLength: 4089
    }
];

const LOCAL_AS = 65000;
const LARGE_ROUTE_COUNT = Number(process.env.GOBGP_BGP_LARGE_ROUTES || 5000);
const INCREMENTAL_ROUTE_COUNT = 5;
const PAGE_SIZE = 25;
const OPEN_CAPABILITIES = [
    BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS,
    BgpConst.BGP_OPEN_CAP_CODE.ROUTE_REFRESH,
    BgpConst.BGP_OPEN_CAP_CODE.FOUR_OCTET_AS
];

function ipv4FromNumber(value) {
    return `${(value >>> 24) & 0xff}.${(value >>> 16) & 0xff}.${(value >>> 8) & 0xff}.${value & 0xff}`;
}

function normalizePrefix(prefix) {
    const separator = prefix.lastIndexOf('/');
    const address = separator >= 0 ? prefix.slice(0, separator) : prefix;
    const mask = separator >= 0 ? Number(prefix.slice(separator + 1)) : null;
    const parsed = ipaddr.parse(address);
    return `${parsed.toString()}/${mask}`;
}

function normalizeAsPath(value) {
    if (Array.isArray(value)) return value.join(' ').trim().replace(/\s+/g, ' ');
    return String(value || '')
        .trim()
        .replace(/\s+/g, ' ');
}

function normalizeLabel(value) {
    if (Array.isArray(value)) return normalizeLabel(value[0]);
    if (value && typeof value === 'object') return normalizeLabel(value.label ?? value.value);
    const number = Number(value);
    return Number.isFinite(number) ? number : null;
}

function normalizePageRoute(family, route) {
    return {
        prefix: normalizePrefix(`${route.ip}/${route.mask}`),
        asPath: normalizeAsPath(route.asPath),
        ...(family.safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST ? { labels: [normalizeLabel(route.label)] } : {})
    };
}

function sortedRoutes(routes) {
    return routes.map(route => JSON.stringify(route)).sort();
}

function expectedPacketCounts(total, perFullPacket) {
    const counts = [];
    let remaining = total;
    while (remaining > 0) {
        const count = Math.min(remaining, perFullPacket);
        counts.push(count);
        remaining -= count;
    }
    return counts;
}

function largeRouteConfig(family) {
    if (family.addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV6_UNC) {
        return {
            addressFamily: family.addressFamily,
            prefix: '2001:db8:520::1',
            mask: '128',
            count: String(LARGE_ROUTE_COUNT),
            customAttr: '',
            rt: ''
        };
    }

    return {
        addressFamily: family.addressFamily,
        prefix: family.addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST ? '10.53.0.1' : '10.52.0.1',
        mask: '32',
        count: String(LARGE_ROUTE_COUNT),
        customAttr: '',
        rt: '',
        labelMode: BgpConst.BGP_LABEL_MODE.INCREMENT,
        labelStart: '16000',
        labelStep: '1'
    };
}

function incrementalRouteConfig(family, index) {
    if (family.addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV6_UNC) {
        return {
            addressFamily: family.addressFamily,
            prefix: `2001:db8:620::${(index + 1).toString(16)}`,
            mask: '128',
            count: '1',
            customAttr: '',
            rt: ''
        };
    }

    return {
        addressFamily: family.addressFamily,
        prefix: ipv4FromNumber((10 << 24) + (63 << 16) + index + 1),
        mask: '32',
        count: '1',
        customAttr: '',
        rt: '',
        labelMode: BgpConst.BGP_LABEL_MODE.FIXED,
        labelStart: String(26000 + index),
        labelStep: '1'
    };
}

function configuredAddressFamilies(family) {
    if (family.addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST) {
        // Keep an empty UNC instance alongside Label in this multi-family fixture.
        return [BgpConst.BGP_ADDR_FAMILY.IPV4_UNC, family.addressFamily];
    }
    return [family.addressFamily];
}

async function generate(app, family, config) {
    const method = family.afi === 2 ? 'Ipv6' : 'Ipv4';
    const result = await app.api('bgp/routes/' + method + '/announce', 'POST', config);
    expect(result.added).toBe(Number(config.count));
}

async function fetchAllPageRoutes(app, family) {
    const routes = [];
    let total;
    for (let page = 1; total === undefined || routes.length < total; page++) {
        const result = await app.api('bgp/routes/query', 'POST', {
            addressFamily: family.addressFamily,
            page,
            pageSize: PAGE_SIZE,
            options: { peerIp: '' }
        });
        if (total === undefined) total = result.total;
        expect(result.total).toBe(total);
        expect(result.list).toHaveLength(Math.min(total - routes.length, PAGE_SIZE));
        routes.push(...result.list);
    }
    return routes;
}

async function startSpeaker(app, family) {
    const addressFamily = configuredAddressFamilies(family);
    const speakerPort = await port();
    const saved = await app.config('bgp', {
        localAs: String(LOCAL_AS),
        routerId: '192.0.2.10',
        addressFamily,
        port: String(speakerPort)
    });
    const state = await app.api('bgp/runtime', 'PUT', { running: true, revision: saved.revision });
    expect(state.running).toBe(true);
    await app.api('bgp/peers/ipv4', 'POST', {
        peerIp: host,
        peerAs: String(LOCAL_AS),
        holdTime: '30',
        openCap: OPEN_CAPABILITIES,
        addressFamily,
        role: '',
        openCapCustom: ''
    });
    return speakerPort;
}

// Forward both directions unmodified. Capture only bytes written by Rust and
// reassemble complete BGP frames independently of TCP chunk boundaries.
async function capture(speakerPort) {
    const sockets = new Set();
    const streams = [];
    const relay = net.createServer(client => {
        const speaker = net.connect(speakerPort, host);
        const chunks = [];
        streams.push(chunks);
        speaker.on('data', data => chunks.push(data));
        for (const socket of [client, speaker]) {
            sockets.add(socket);
            socket.on('error', () => socket.destroy());
            socket.on('close', () => {
                sockets.delete(socket);
                (socket === speaker ? client : speaker).destroy();
            });
        }
        client.pipe(speaker).pipe(client);
    });
    relay.listen(0, host);
    await once(relay, 'listening');
    return {
        port: relay.address().port,
        streams,
        close: async () => {
            for (const socket of sockets) socket.destroy();
            await new Promise(resolve => relay.close(resolve));
        }
    };
}

function updatePackets(streams, family) {
    const packets = [];
    for (const chunks of streams) {
        let data = Buffer.concat(chunks);
        while (data.length) {
            expect(data.length).toBeGreaterThanOrEqual(BgpConst.BGP_HEAD_LEN);
            expect(data.subarray(0, BgpConst.BGP_MARKER_LEN).every(byte => byte === 0xff)).toBe(true);
            const length = data.readUInt16BE(BgpConst.BGP_MARKER_LEN);
            expect(length).toBeGreaterThanOrEqual(BgpConst.BGP_HEAD_LEN);
            expect(length).toBeLessThanOrEqual(BgpConst.BGP_MAX_PKT_SIZE);
            const frame = data.subarray(0, length);
            expect(frame).toHaveLength(length);
            data = data.subarray(length);
            if (frame[BgpConst.BGP_HEAD_LEN - 1] !== BgpConst.BGP_PACKET_TYPE.UPDATE) continue;
            const parsed = parseBgpPacket(frame);
            expect(parsed.valid, parsed.error).toBe(true);
            const reach = parsed.pathAttributes.find(a => a.mpReach)?.mpReach;
            const nlri = reach?.nlri || parsed.nlri || [];
            if (!nlri.length) continue;
            expect(reach?.afi ?? 1).toBe(family.afi);
            expect(reach?.safi ?? 1).toBe(family.safi);
            packets.push({ length, nlriCount: nlri.length, nlri });
        }
    }
    return packets;
}

async function waitForRouteCount(peer, count) {
    let routes;
    await expect
        .poll(
            async () => {
                routes = await peer.request('routes');
                return routes.length;
            },
            { timeout: 90000, message: 'GoBGP local RIB route count' }
        )
        .toBe(count);
    return routes;
}

function rendererAttributeColumns(family) {
    // Assert the actual default workspace schema, including every displayed
    // path attribute. RD/Path ID/RT are no longer unconditional list columns.
    const types = ['origin', 'asPath', 'nextHop', 'med', 'localPref', 'communities', 'extendedCommunities'];
    if (family.addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV6_UNC) {
        types.splice(types.indexOf('nextHop'), 1);
        types.unshift('mpNextHop');
    } else if (family.addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST) {
        types.splice(types.indexOf('nextHop'), 1);
        types.unshift('mpNextHop', 'label');
    }
    return types.map(type => {
        const definition = attributeRegistry.attributes.find(entry => entry.type === type);
        if (!definition?.resultColumn) throw new Error(`Missing renderer column schema for ${type}`);
        return definition;
    });
}

function typedRouteTargets(value) {
    return String(value ?? '')
        .trim()
        .split(/\s+/)
        .filter(Boolean)
        .map(target => `rt:${target}`)
        .join(' ');
}

function expectedRendererCells(family, route) {
    return [
        `${route.ip}/${route.mask}`,
        ...rendererAttributeColumns(family).map(definition => {
            let value = route[definition.resultColumn.key];
            if ((definition.section || 'attributes') === 'attributes' && Array.isArray(route.pathAttributes)) {
                const instance = route.pathAttributes.find(
                    attribute =>
                        attribute.type === definition.type ||
                        (definition.type === 'extendedCommunities' && attribute.type === 'rt')
                );
                value = instance?.type === 'rt' ? typedRouteTargets(instance.value) : instance?.value;
            }
            if (definition.type === 'extendedCommunities' && (value === undefined || value?.length === 0) && route.rt) {
                value = typedRouteTargets(route.rt);
            }
            if (value === null || value === undefined || value === '') return '—';
            const option = definition.resultColumn.options?.find(entry => String(entry.value) === String(value));
            const text = Array.isArray(value) ? value.join(' ') : value;
            return String(option?.label ?? (text === '' ? '—' : text))
                .trim()
                .replace(/\s+/g, ' ');
        })
    ];
}

async function readRendererRows(table) {
    return table.locator('.nn-table-tbody > .nn-table-row').evaluateAll(rows =>
        rows.map(row =>
            Array.from(row.querySelectorAll(':scope > .nn-table-cell'))
                .slice(0, -1)
                .map(cell =>
                    String(cell.innerText || '')
                        .trim()
                        .replace(/\s+/g, ' ')
                )
        )
    );
}

async function assertRendererPage(page, app, family, routes) {
    await page.goto(app.origin + family.pageRoute);
    await expect(page.getByTestId(family.pageTestId)).toBeVisible();

    await expect(page.getByText(`共 ${routes.length} 条，每页 ${PAGE_SIZE} 条`)).toBeVisible({ timeout: 30000 });
    const table = page.getByTestId(family.tableTestId);
    await expect(table.locator('.nn-table-thead .nn-table-cell')).toHaveText([
        '前缀',
        ...rendererAttributeColumns(family).map(definition => definition.resultColumn.title),
        '操作'
    ]);
    const lastPage = Math.ceil(routes.length / PAGE_SIZE);
    const rows = table.locator('.nn-table-tbody > .nn-table-row');
    const pagination = lastPage > 1 ? table.getByRole('navigation', { name: '表格分页' }) : null;
    const pageJumper = pagination ? pagination.getByRole('spinbutton', { name: '跳转页码' }) : null;

    for (let currentPage = 1; currentPage <= lastPage; currentPage += 1) {
        const expectedRows = routes
            .slice((currentPage - 1) * PAGE_SIZE, currentPage * PAGE_SIZE)
            .map(route => expectedRendererCells(family, route));
        if (currentPage > 1) {
            await pageJumper.fill(String(currentPage));
            await pageJumper.press('Enter');
        }
        await expect(rows).toHaveCount(expectedRows.length, { timeout: 30000 });
        await expect(rows.first().locator('.nn-table-cell').first()).toHaveText(expectedRows[0][0], {
            timeout: 30000
        });
        expect(await readRendererRows(table), `${family.name} renderer page ${currentPage}`).toEqual(expectedRows);
    }
}

function assertRouteParity(family, pageRoutes, peerRoutes) {
    const received = peerRoutes.map(route => ({
        prefix: normalizePrefix(route.prefix),
        asPath: normalizeAsPath(route.asPath),
        ...(route.labels ? { labels: route.labels } : {})
    }));
    expect(sortedRoutes(received), family.name + ' GoBGP local RIB').toEqual(
        sortedRoutes(pageRoutes.map(route => normalizePageRoute(family, route)))
    );
}

function assertLabeledWireParity(family, pageRoutes, updates) {
    if (family.safi !== BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST) return;
    const pageLabels = pageRoutes
        .map(route => `${normalizePrefix(`${route.ip}/${route.mask}`)}|${normalizeLabel(route.label)}`)
        .sort();
    const wireLabels = updates
        .flatMap(packet => packet.nlri || [])
        .map(
            route =>
                `${normalizePrefix(`${route.prefix}/${route.length}`)}|${normalizeLabel(route.labels ?? route.label)}`
        )
        .sort();
    expect(wireLabels).toEqual(pageLabels);
}

for (const family of ADDRESS_FAMILIES) {
    for (const incremental of [true, false]) {
        const mode = incremental ? 'individual updates' : 'full UPDATE packing';
        test(family.name + ' ' + mode + ' matches GoBGP and every renderer page', async ({ app, page }) => {
            test.setTimeout(180000);
            const relay = await capture(await startSpeaker(app, family));
            let peer;
            try {
                peer = await startGoBgpTool('route-peer', [
                    '-port',
                    String(relay.port),
                    '-asn',
                    String(LOCAL_AS),
                    '-afi',
                    String(family.afi),
                    '-safi',
                    String(family.safi)
                ]);
                await expect.poll(() => peer.request('state'), { timeout: 60000 }).toBe('SESSION_STATE_ESTABLISHED');
                await expect
                    .poll(
                        async () =>
                            (await app.api('bgp/peers'))[family.addressFamily]?.find(p => p.peerIp === host)?.peerState,
                        { timeout: 60000 }
                    )
                    .toBe('Established');
                const count = incremental ? INCREMENTAL_ROUTE_COUNT : LARGE_ROUTE_COUNT;
                if (incremental) {
                    for (let i = 0; i < count; i++) {
                        await generate(app, family, incrementalRouteConfig(family, i));
                        await waitForRouteCount(peer, i + 1);
                    }
                } else {
                    await generate(app, family, largeRouteConfig(family));
                }
                const peerRoutes = await waitForRouteCount(peer, count);
                const rows = await fetchAllPageRoutes(app, family);
                expect(rows).toHaveLength(count);
                assertRouteParity(family, rows, peerRoutes);
                const packets = updatePackets(relay.streams, family);
                assertLabeledWireParity(family, rows, packets);
                const expected = expectedPacketCounts(count, incremental ? 1 : family.fullPacketNlri);
                expect(packets.map(packet => packet.nlriCount)).toEqual(expected);
                for (const packet of packets) {
                    if (incremental) expect(packet.length).toBeLessThan(family.fullPacketLength);
                    else if (packet.nlriCount === family.fullPacketNlri)
                        expect(packet.length).toBe(family.fullPacketLength);
                }
                await assertRendererPage(page, app, family, rows);
            } catch (error) {
                const state = await peer?.request('state').catch(e => e.message);
                const streamLengths = relay.streams.map(chunks => chunks.map(chunk => chunk.length));
                await test.info().attach('bgp-gobgp-diagnostics.json', {
                    body: Buffer.from(JSON.stringify({ state, streamLengths })),
                    contentType: 'application/json'
                });
                throw error;
            } finally {
                try {
                    if (peer) await peer.close();
                } finally {
                    await relay.close();
                }
            }
        });
    }
}
