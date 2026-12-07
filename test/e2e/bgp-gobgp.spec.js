const ipaddr = require('ipaddr.js');
const { test, expect } = require('../../scripts/e2e-support/electron-test');
const { BgpE2eController, getBrowserMockScript } = require('../../scripts/e2e-support');
const { startGoBgpTool } = require('../../scripts/e2e-support/gobgp-tool');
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
const PEER_IP = '127.0.0.1';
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

async function generateRoutes(page, family, config) {
    const method =
        family.addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV6_UNC ? 'generateIpv6Routes' : 'generateIpv4Routes';
    const result = await page.evaluate(({ methodName, routeConfig }) => window.bgpApi[methodName](routeConfig), {
        methodName: method,
        routeConfig: config
    });
    expect(result.status, result.msg).toBe('success');
    return result;
}

async function fetchAllPageRoutes(page, family) {
    return page.evaluate(
        async ({ addressFamily, pageSize }) => {
            const routes = [];
            let current = 1;
            let total = 0;
            do {
                const response = await window.bgpApi.getRoutes(addressFamily, current, pageSize);
                if (response.status !== 'success') throw new Error(response.msg || 'getRoutes failed');
                total = Number(response.data.total || 0);
                routes.push(...(response.data.list || []));
                current += 1;
            } while (routes.length < total);
            return { routes, total };
        },
        { addressFamily: family.addressFamily, pageSize: PAGE_SIZE }
    );
}

async function startBgp(page, controller, family) {
    controller.setAdvertisedNextHop('192.0.2.10');
    const result = await page.evaluate(
        ({ localAs, addressFamilies }) =>
            window.bgpApi.startBgp({
                localAs: String(localAs),
                routerId: '192.0.2.10',
                addressFamily: addressFamilies
            }),
        { localAs: LOCAL_AS, addressFamilies: configuredAddressFamilies(family) }
    );
    expect(result.status, result.msg).toBe('success');

    const peerResult = await page.evaluate(
        ({ peerIp, peerAs, addressFamilies, openCap }) =>
            window.bgpApi.configIpv4Peer({
                peerIp,
                peerAs: String(peerAs),
                holdTime: '30',
                openCap,
                addressFamily: addressFamilies,
                role: '',
                openCapCustom: ''
            }),
        {
            peerIp: PEER_IP,
            peerAs: LOCAL_AS,
            addressFamilies: configuredAddressFamilies(family),
            openCap: OPEN_CAPABILITIES
        }
    );
    expect(peerResult.status, peerResult.msg).toBe('success');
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

async function assertRendererPage(page, family, routes) {
    await page.goto(family.pageRoute);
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

function familyUpdatePackets(controller, family) {
    return controller
        .getCapturedBgpPackets(BgpConst.BGP_PACKET_TYPE.UPDATE)
        .filter(packet => packet.afi === family.afi && packet.safi === family.safi && packet.nlriCount > 0);
}

function assertLabeledWireParity(family, pageRoutes, updates) {
    if (family.safi !== BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST) return;
    const pageLabels = pageRoutes
        .map(route => `${normalizePrefix(`${route.ip}/${route.mask}`)}|${normalizeLabel(route.label)}`)
        .sort();
    const wireLabels = updates
        .flatMap(packet => packet.nlri || [])
        .map(route => `${normalizePrefix(`${route.prefix}/${route.length}`)}|${normalizeLabel(route.label)}`)
        .sort();
    expect(wireLabels).toEqual(pageLabels);
}

test.describe('BGP to GoBGP route/page parity', () => {
    test.skip(
        process.env.GOBGP_BGP_E2E !== '1',
        'Set GOBGP_BGP_E2E=1 to run the GoBGP renderer interoperability tests'
    );

    let controller;
    let peer;

    test.beforeEach(async ({ page }) => {
        controller = new BgpE2eController();
        const bgpPort = await BgpE2eController.getFreePort();
        controller.setBgpPort(bgpPort);

        await page.exposeFunction('__bgpE2eCall', (method, ...args) => controller.call(method, ...args));
        controller.onEvent(event => {
            page.evaluate(({ type, data }) => window.__bgpE2eEmit?.(type, data), event).catch(() => {});
        });
        await page.addInitScript({ content: getBrowserMockScript('bgp') });
        await page.goto('/#/bgp/bgp-config');
        await expect(page.getByTestId('bgp-config-page')).toBeVisible();
    });

    test.afterEach(async ({ page: _page }, testInfo) => {
        if (testInfo.status !== testInfo.expectedStatus) {
            const diagnostics = {
                controllerTimeline: controller?.timeline || [],
                capturedBgpPackets: controller?.getCapturedBgpPackets() || [],
                goBgpState: peer ? await peer.request('state').catch(error => error.message) : undefined
            };
            await testInfo.attach('bgp-gobgp-diagnostics.json', {
                body: Buffer.from(JSON.stringify(diagnostics, null, 2)),
                contentType: 'application/json'
            });
        }
        try {
            if (peer) await peer.close();
        } finally {
            if (controller) await controller.cleanup();
            controller = null;
            peer = null;
        }
    });

    async function connectPeer(page, family) {
        await startBgp(page, controller, family);
        peer = await startGoBgpTool('route-peer', [
            '-port',
            String(controller.bgpPort),
            '-asn',
            String(LOCAL_AS),
            '-afi',
            String(family.afi),
            '-safi',
            String(family.safi)
        ]);
        await expect.poll(() => peer.request('state'), { timeout: 60000 }).toBe('SESSION_STATE_ESTABLISHED');
        await controller.waitForPeerState(PEER_IP, 'Established', 60000, family.addressFamily);
    }

    for (const family of ADDRESS_FAMILIES) {
        test(`${family.name}: fills 4096-byte UPDATEs and matches GoBGP with every renderer page`, async ({ page }) => {
            test.setTimeout(180000);
            await connectPeer(page, family);
            controller.clearCapturedBgpPackets();
            await generateRoutes(page, family, largeRouteConfig(family));

            const peerRoutes = await waitForRouteCount(peer, LARGE_ROUTE_COUNT);
            const pageSnapshot = await fetchAllPageRoutes(page, family);
            expect(pageSnapshot.total).toBe(LARGE_ROUTE_COUNT);
            assertRouteParity(family, pageSnapshot.routes, peerRoutes);
            await assertRendererPage(page, family, pageSnapshot.routes);

            const updates = familyUpdatePackets(controller, family);
            assertLabeledWireParity(family, pageSnapshot.routes, updates);
            const expectedCounts = expectedPacketCounts(LARGE_ROUTE_COUNT, family.fullPacketNlri);
            expect(updates.map(packet => packet.nlriCount)).toEqual(expectedCounts);
            for (const packet of updates) {
                expect(packet.validLength).toBe(true);
                expect(packet.valid, packet.parseError || packet.error).toBe(true);
                expect(packet.length).toBeLessThanOrEqual(BgpConst.BGP_MAX_PKT_SIZE);
                if (packet.nlriCount === family.fullPacketNlri) {
                    expect(packet.length).toBe(family.fullPacketLength);
                }
            }
        });

        test(`${family.name}: sends count=1 changes without batching and stays equal to GoBGP/page`, async ({
            page
        }) => {
            test.setTimeout(180000);
            await connectPeer(page, family);
            controller.clearCapturedBgpPackets();

            for (let index = 0; index < INCREMENTAL_ROUTE_COUNT; index += 1) {
                await generateRoutes(page, family, incrementalRouteConfig(family, index));
                await waitForRouteCount(peer, index + 1);
            }

            const pageSnapshot = await fetchAllPageRoutes(page, family);
            const peerRoutes = await waitForRouteCount(peer, INCREMENTAL_ROUTE_COUNT);
            expect(pageSnapshot.total).toBe(INCREMENTAL_ROUTE_COUNT);
            assertRouteParity(family, pageSnapshot.routes, peerRoutes);
            await assertRendererPage(page, family, pageSnapshot.routes);

            const updates = familyUpdatePackets(controller, family);
            assertLabeledWireParity(family, pageSnapshot.routes, updates);
            expect(updates).toHaveLength(INCREMENTAL_ROUTE_COUNT);
            expect(updates.map(packet => packet.nlriCount)).toEqual(
                Array.from({ length: INCREMENTAL_ROUTE_COUNT }, () => 1)
            );
            updates.forEach(packet => {
                expect(packet.validLength).toBe(true);
                expect(packet.valid, packet.parseError || packet.error).toBe(true);
                expect(packet.length).toBeLessThan(family.fullPacketLength);
            });
        });
    }
});
