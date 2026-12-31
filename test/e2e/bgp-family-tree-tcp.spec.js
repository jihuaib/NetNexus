const { test, expect } = require('../../scripts/e2e-support/electron-test');
const { BgpE2eController, getBrowserMockScript } = require('../../scripts/e2e-support');
const { selectTabsItem } = require('../../scripts/e2e-support/page-test-helper');
const BgpConst = require('../../electron/const/bgpConst');
const { capabilityCode } = require('../../shared/bgpUnreachability.json');
const ipaddr = require('ipaddr.js');

const AF = BgpConst.BGP_ADDR_FAMILY;
const capabilities = [1, 2, 65];
const attributes = [
    { type: 'origin', mode: 'fixed', value: 'IGP' },
    { type: 'asPath', mode: 'fixed', value: '65000' },
    { type: 'med', mode: 'increment', start: 10, step: 1 },
    { type: 'med', mode: 'fixed', value: 99 },
    { type: 'localPref', mode: 'fixed', value: 150 },
    { type: 'extendedCommunities', mode: 'fixed', value: 'rt:65000:100' }
];
const profiles = [
    {
        family: AF.IPV4_QP,
        afi: 1,
        clientFamily: 'ipv4-qp',
        prefix: '198.51.100.1',
        mask: 32,
        api: 'generateIpv4QpRoutes'
    },
    {
        family: AF.IPV6_QP,
        afi: 2,
        clientFamily: 'ipv6-qp',
        prefix: '2001:db8:100::1',
        mask: 128,
        api: 'generateIpv6QpRoutes'
    }
];

function updates(controller, mark, afi, safi, withdraw = false) {
    return controller
        .getClientUpdates()
        .slice(mark)
        .filter(update => {
            const mp = withdraw ? update.mpUnreach : update.mpReach;
            return mp?.afi === afi && mp?.safi === safi && (withdraw ? mp.withdrawnCount : mp.nlriCount) > 0;
        });
}
async function announced(controller, mark, afi, safi, count) {
    await expect
        .poll(() => updates(controller, mark, afi, safi).reduce((sum, update) => sum + update.mpReach.nlriCount, 0))
        .toBe(count);
    return updates(controller, mark, afi, safi);
}
async function withdrawn(controller, mark, afi, safi, count) {
    await expect
        .poll(() =>
            updates(controller, mark, afi, safi, true).reduce((sum, update) => sum + update.mpUnreach.withdrawnCount, 0)
        )
        .toBe(count);
    return updates(controller, mark, afi, safi, true);
}
async function generate(page, api, config) {
    const result = await page.evaluate(({ method, payload }) => window.bgpApi[method](payload), {
        method: api,
        payload: config
    });
    expect(result.status, result.msg).toBe('success');
}
async function snapshot(controller, family, routeType) {
    const result = await controller.invokeWorker('getRoutes', {
        addressFamily: family,
        page: 1,
        pageSize: 100,
        ...(routeType ? { routeType } : {})
    });
    expect(result.status, result.msg).toBe('success');
    return result.data;
}
async function closeToasts(page) {
    const close = page.locator('.nn-toast:not(.nn-toast-leaving) .nn-toast-close');
    while (await close.count()) await close.first().click();
    await expect(page.locator('.nn-toast')).toHaveCount(0);
}
async function startPeer(page, controller, { family, clientFamily, addPath = false }) {
    controller.setBgpPort(await BgpE2eController.getFreePort());
    const result = await page.evaluate(
        async ({ addressFamily, openCap, paths }) => {
            const started = await window.bgpApi.startBgp({
                localAs: '65000',
                routerId: '192.0.2.10',
                addressFamily: [addressFamily]
            });
            if (started.status !== 'success') return started;
            return window.bgpApi.configIpv4Peer({
                peerIp: '127.0.0.1',
                peerAs: '65000',
                holdTime: '90',
                openCap,
                addressFamily: [addressFamily],
                addressFamilyConfig: { [addressFamily]: { sendAddPath: paths } }
            });
        },
        { addressFamily: family, openCap: addPath ? [...capabilities, 69] : capabilities, paths: addPath }
    );
    expect(result.status, result.msg).toBe('success');
    await controller.startMockClient({
        localAs: 65000,
        routerId: '192.0.2.20',
        addressFamilies: [clientFamily],
        addPathAddressFamilies: addPath ? [clientFamily] : []
    });
    await controller.waitForClientEvent('established');
    await controller.waitForPeerState('127.0.0.1', 'Established', 10000, family);
}
function medValues(update) {
    return update.pathAttributes
        .filter(attribute => attribute.typeCode === 4)
        .map(attribute => Buffer.from(attribute.valueHex, 'hex').readUInt32BE(0));
}
function groupConfig(id, family, extra) {
    return {
        groupId: id,
        groupName: `Family ${id}`,
        addressFamily: family,
        count: '3',
        nlriEncoding: 'mpReach',
        attributeRules: attributes,
        ...extra
    };
}
function ipv6Bits(address) {
    return ipaddr
        .parse(address)
        .toByteArray()
        .reduce((value, byte) => (value << 8n) | BigInt(byte), 0n);
}
function qpKeys(routes) {
    return routes
        .map(route => `${ipv6Bits(route.ip ?? route.prefix)}|${route.mask ?? route.length}|${route.dqpn}`)
        .sort();
}

test.describe('BGP family trees over actual TCP', () => {
    let controller;
    test.beforeEach(async ({ page }) => {
        controller = new BgpE2eController();
        await page.exposeFunction('__bgpE2eCall', (method, ...args) => controller.call(method, ...args));
        controller.onEvent(event =>
            page.evaluate(({ type, data }) => window.__bgpE2eEmit?.(type, data), event).catch(() => {})
        );
        await page.addInitScript({ content: getBrowserMockScript('bgp') });
        await page.goto('/#/bgp/bgp-config');
    });
    test.afterEach(async () => {
        if (controller) await controller.cleanup();
    });

    test('IPv6 peer restores and validates its Unreachability OPEN capability', async ({ page }) => {
        const families = [AF.IPV6_UNC, AF.IPV6_UNREACHABILITY];
        const started = await controller.startBgp({
            localAs: '65000',
            routerId: '192.0.2.10',
            addressFamily: families
        });
        expect(started.status, started.msg).toBe('success');
        await controller.call('saveIpv6PeerConfig', {
            peerIpv6: '2001:db8::1',
            openCapIpv6: [...capabilities, capabilityCode],
            addressFamilyIpv6: families,
            addressFamilyConfig: { [AF.IPV6_UNREACHABILITY]: { sendAddPath: true, forwardUnreachability: true } }
        });
        await page.getByRole('tab', { name: '邻居配置', exact: true }).click();
        const tab = page.getByRole('tab', { name: 'IPv6邻居', exact: true });
        await tab.click();
        const code = page.getByTestId('bgp-ipv6-peer-unreachability-code');
        const aggregation = page.getByTestId('bgp-ipv6-peer-unreachability-aggregation');
        await expect(aggregation.getByRole('checkbox')).toBeChecked();
        await expect(code).toHaveValue(String(capabilityCode));
        for (const invalid of ['0', '256', '-1', '1.2', 'abc', '']) {
            await code.fill(invalid);
            await expect(page.getByText('不可达能力 Code 必须是 1–255 的整数')).toBeVisible();
        }
        for (const reserved of [1, 2, 5, 9, 65, 69]) {
            await code.fill(String(reserved));
            await expect(page.getByText(`Code ${reserved} 与标准 OPEN 能力冲突`)).toBeVisible();
        }
        const save = page.getByTestId('bgp-config-ipv6-peer-button');
        await save.click();
        await expect(page.locator('.nn-toast-error')).toBeVisible();
        expect(controller.savedIpv6PeerConfig.unreachabilityCapability).toBeUndefined();
        await code.fill('255');
        await aggregation.click();
        await save.click();
        await expect
            .poll(() => controller.savedIpv6PeerConfig.unreachabilityCapability)
            .toEqual({ enabled: true, code: 255, aggregation: false });
        expect(controller.savedIpv6PeerConfig.openCapIpv6).toEqual(capabilities);
        expect(controller.savedIpv6PeerConfig.addressFamilyConfig[AF.IPV6_UNREACHABILITY]).toBeUndefined();
        await page.reload();
        await tab.click();
        await expect(code).toHaveValue('255');
        await expect(aggregation.getByRole('checkbox')).not.toBeChecked();
    });

    for (const [family, clientFamily, label, afi, safi, sample, capability] of [
        [AF.IPV4_MULTICAST, 'ipv4-multicast', 'IPv4 Multicast', 1, 2, '192.0.2.2'],
        [AF.IPV6_MULTICAST, 'ipv6-multicast', 'IPv6 Multicast', 2, 2, '2001:db8:0:1::'],
        [AF.IPV4_MDT, 'ipv4-mdt', 'IPv4 MDT', 1, 66, '232.1.1.1'],
        [AF.IPV4_UNREACHABILITY, 'ipv4-unreachability', 'IPv4 Unreachability', 1, 81, '192.0.2.2', 'A=1'],
        [AF.IPV6_UNREACHABILITY, 'ipv6-unreachability', 'IPv6 Unreachability', 2, 81, '2001:db8::2', 'A=0'],
        [AF.IPV4_UNREACHABILITY, 'ipv4-unreachability', 'IPv4 Unreachability', 1, 81, '192.0.2.2', 'disabled']
    ]) {
        const title = capability ? `${label} with OPEN capability ${capability}` : label;
        test(title + ' negotiates and withdraws routes over TCP', async ({ page }) => {
            const unreachability = safi === 81;
            const aggregation = capability === 'A=1';
            const code = aggregation ? 251 : capabilityCode;
            await page.setViewportSize(unreachability ? { width: 1580, height: 780 } : { width: 1640, height: 960 });
            controller.setBgpPort(await BgpE2eController.getFreePort());
            const selectFamily = async testId => {
                await page.getByTestId(testId).click();
                await page.getByRole('option', { name: label, exact: true }).click();
                await page.keyboard.press('Escape');
            };
            await page.getByTestId('bgp-local-as-input').fill('65000');
            if (unreachability) await page.getByTestId('bgp-router-id-input').fill('192.0.2.10');
            await selectFamily('bgp-address-family-select');
            await page.getByTestId('bgp-start-button').click();
            await expect(page.getByTestId('bgp-stop-button')).toBeEnabled();
            await page.getByRole('tab', { name: '邻居配置', exact: true }).click();
            await page.getByTestId('bgp-ipv4-peer-ip-input').fill('127.0.0.1');
            await page.getByTestId('bgp-ipv4-peer-as-input').fill('65000');
            await selectFamily('bgp-ipv4-peer-address-family-select');
            if (unreachability) {
                const setting = name => page.getByTestId('bgp-ipv4-peer-unreachability-' + name);
                await expect(setting('enabled').getByRole('checkbox')).toBeChecked();
                await expect(setting('aggregation').getByRole('checkbox')).not.toBeChecked();
                await expect(setting('code')).toHaveValue(String(capabilityCode));
                await expect(page.getByTestId(`bgp-ipv4-peer-add-path-${family}-checkbox`)).toHaveCount(0);
                if (aggregation) {
                    await setting('code').fill(String(code));
                    await setting('aggregation').click();
                }
                if (capability === 'disabled') {
                    await setting('enabled').click();
                    await expect(setting('code')).toBeDisabled();
                    await expect(setting('aggregation').getByRole('checkbox')).toBeDisabled();
                }
            }
            await page.getByTestId('bgp-config-ipv4-peer-button').click();
            await selectTabsItem(page, page.locator('.bgp-peer-info-tabs'), label + '邻居');
            const peers = page.getByTestId('bgp-' + clientFamily + '-peer-table');
            await expect(peers).toContainText('127.0.0.1');
            await controller.startMockClient({
                localAs: 65000,
                addressFamilies: [clientFamily],
                unreachabilityAggregation: aggregation,
                unreachabilityCode: aggregation ? code : undefined
            });
            await expect(peers).toContainText('Established');
            const open = await controller.waitForClientEvent('received-packet', packet => packet.type === 1);
            expect(open.capabilities).toContainEqual(expect.objectContaining({ code: 1, afi, safi }));
            if (unreachability) {
                const matches = open.capabilities.filter(item => [capabilityCode, code].includes(item.code));
                expect(matches).toEqual(
                    capability === 'disabled' ? [] : [expect.objectContaining({ code, aggregation })]
                );
                await expect(peers).not.toContainText('ADD-PATH');
                await closeToasts(page);
                await page.mouse.move(0, 0);
                await page.screenshot({ path: test.info().outputPath(clientFamily + '-peer.png'), fullPage: true });
                await page.setViewportSize({ width: 1800, height: 1120 });
            }
            await selectTabsItem(page, page.locator('.fixed-tabs'), label + '路由');
            const control = name => page.getByTestId('bgp-' + clientFamily + '-' + name);
            await expect(control('generate-routes-button')).toBeEnabled();
            const group = await control('route-workspace').getAttribute('data-active-group-id');
            await control('tree-nlri-' + group).click();
            await control('route-count-input').fill('2');
            await expect(control('nlri-preview')).toContainText(sample);
            if (unreachability) {
                await expect(control('nlri-add-addPath')).toHaveCount(0);
                for (const index of [2, 3]) {
                    await control('add-reporter').click();
                    await control(`reporter-${index}-routerId`).fill('198.51.100.8');
                    await control(`reporter-${index}-asn`).fill('65001');
                    await control(`reporter-${index}-reason`).fill('7');
                    await control(`reporter-${index}-timestamp`).fill('1733789400');
                }
            }
            const mark = controller.getClientUpdates().length;
            await control('generate-routes-button').click();
            const packets = await announced(controller, mark, afi, safi, 2);
            await expect(control('route-table')).toContainText(sample);
            if (unreachability) {
                const local = { routerId: '192.0.2.10', asn: 65000, reason: 9 };
                const extra = {
                    routerId: '198.51.100.8',
                    asn: 65001,
                    reason: 7,
                    timestamp: '1733789400'
                };
                for (const route of packets.flatMap(packet => packet.mpReach.nlri)) {
                    expect(route.reporters).toEqual([local, extra, extra]);
                }
                await expect(control('route-table')).toContainText(extra.routerId);
                await control('route-table').getByRole('button', { name: '详情' }).first().click();
                const detail = page.getByTestId('bgp-route-detail-modal');
                await expect(detail).toContainText('Reporter 3');
                await expect(detail).toContainText(extra.timestamp);
                await expect(detail).not.toContainText('Path ID');
                await page.keyboard.press('Escape');
                await expect(page.getByText('邻居接收', { exact: true })).toHaveCount(0);
                await page.mouse.move(0, 0);
            }
            await closeToasts(page);
            await page.screenshot({ path: test.info().outputPath(clientFamily + '.png'), fullPage: true });
            await control('tree-group-' + group).click({ button: 'right' });
            await control('withdraw-group-button').click();
            const withdrawals = await withdrawn(controller, mark, afi, safi, 2);
            if (unreachability) {
                for (const route of withdrawals.flatMap(packet => packet.mpUnreach.withdrawnRoutes))
                    expect(route.reporters).toBeUndefined();
            }
            expect((await snapshot(controller, family)).total).toBe(0);
        });
    }

    test('Unreachability can use the current timestamp, omit it or remove all Reporters', async ({ page }) => {
        await page.setViewportSize({ width: 1580, height: 960 });
        await startPeer(page, controller, { family: AF.IPV4_UNREACHABILITY, clientFamily: 'ipv4-unreachability' });
        await selectTabsItem(page, page.locator('.fixed-tabs'), 'IPv4 Unreachability路由');
        const control = name => page.getByTestId('bgp-ipv4-unreachability-' + name);
        const send = async () => {
            const mark = controller.getClientUpdates().length;
            await control('generate-routes-button').click();
            const [packet] = await announced(controller, mark, 1, 81, 1);
            return packet.mpReach.nlri[0].reporters;
        };
        await expect(control('generate-routes-button')).toBeEnabled();
        const group = await control('route-workspace').getAttribute('data-active-group-id');
        await control('tree-nlri-' + group).click();
        const timestamp = control('reporter-1-timestamp');
        const local = { routerId: '192.0.2.10', asn: 65000, reason: 9 };
        await expect(timestamp).toHaveValue('');
        const before = Math.floor(Date.now() / 1000);
        await control('reporter-1-timestamp-now').click();
        const value = await timestamp.inputValue();
        expect(Number(value)).toBeGreaterThanOrEqual(before);
        expect(Number(value)).toBeLessThanOrEqual(Math.floor(Date.now() / 1000));
        expect(await send()).toEqual([{ ...local, timestamp: value }]);

        const editor = page.getByRole('region', { name: '不可达报告' });
        await editor.getByRole('button', { name: '清空输入' }).click();
        await expect(timestamp).toHaveValue('');
        expect(await send()).toEqual([local]);
        await page.getByRole('button', { name: '删除 Reporter 1' }).click();
        await expect(timestamp).toHaveCount(0);
        expect(await send()).toEqual([]);

        await control('add-reporter').click();
        await expect(timestamp).toHaveValue('');
        await control('add-reporter').click();
        await page.getByRole('button', { name: '清空 Reporter' }).click();
        await expect(page.getByText('Reporter TLV · 0')).toBeVisible();
    });

    test('Link-State negotiates from the peer form and updates numbered links in place', async ({ page }) => {
        await page.setViewportSize({ width: 1640, height: 960 });
        controller.setBgpPort(await BgpE2eController.getFreePort());
        const selectFamily = async testId => {
            await page.getByTestId(testId).click();
            await page.getByRole('option', { name: 'Link-State', exact: true }).click();
            await page.keyboard.press('Escape');
        };
        await page.getByTestId('bgp-local-as-input').fill('65000');
        await selectFamily('bgp-address-family-select');
        await page.getByTestId('bgp-start-button').click();
        await expect(page.getByTestId('bgp-stop-button')).toBeEnabled();
        await page.getByRole('tab', { name: '邻居配置', exact: true }).click();
        await page.getByTestId('bgp-ipv4-peer-ip-input').fill('127.0.0.1');
        await page.getByTestId('bgp-ipv4-peer-as-input').fill('65000');
        await selectFamily('bgp-ipv4-peer-address-family-select');
        await page.getByTestId('bgp-config-ipv4-peer-button').click();
        await expect
            .poll(async () => (await controller.invokeWorker('getPeerInfo', null)).data[AF.LINK_STATE]?.length)
            .toBe(1);
        await controller.startMockClient({ localAs: 65000, addressFamilies: ['link-state'] });
        await controller.waitForPeerState('127.0.0.1', 'Established', 10000, AF.LINK_STATE);
        await page.getByRole('tab', { name: 'Link-State路由', exact: true }).click();
        const control = name => page.getByTestId(`bgp-link-state-${name}`);
        await expect(control('generate-routes-button')).toBeEnabled();
        const group = await control('route-workspace').getAttribute('data-active-group-id');
        await control(`tree-nlri-${group}`).click();
        await control('route-routeType-select').click();
        await page.getByRole('option', { name: 'Type 2 · Link', exact: true }).click();
        await control('route-linkMode-select').click();
        await page.getByRole('option', { name: 'IPv4', exact: true }).click();
        await control('route-count-input').fill('2');
        await expect(control('nlri-preview')).toContainText('192.0.2.4');
        const mark = controller.getClientUpdates().length;
        await control('generate-routes-button').click();
        const first = await announced(controller, mark, 16388, 71, 2);
        const table = control('route-table');
        await expect(table).toContainText('192.0.2.3');
        await closeToasts(page);
        await page.screenshot({ path: test.info().outputPath('bgp-route-link-state.png'), fullPage: true });
        const secondMark = controller.getClientUpdates().length;
        await control('tree-field-igpMetric').click();
        await control('route-igpMetric-input').fill('65536');
        await control('generate-routes-button').click();
        await expect(control('route-igpMetric-input')).toHaveAttribute('aria-invalid', 'true');
        await expect(page.locator('.nn-toast')).toContainText('请检查路由配置信息是否正确');
        await closeToasts(page);
        await control('route-igpMetric-input').fill('25');
        await control('generate-routes-button').click();
        const changed = await announced(controller, secondMark, 16388, 71, 2);
        expect(changed[0].pathAttributes.find(a => a.typeCode === 29).valueHex).toBe('044700020019');
        expect(changed.flatMap(packet => packet.mpReach.nlri)).toEqual(first.flatMap(packet => packet.mpReach.nlri));
        expect(updates(controller, secondMark, 16388, 71, true)).toHaveLength(0);
        expect((await snapshot(controller, AF.LINK_STATE)).total).toBe(2);
    });

    for (const [family, clientFamily, label, safi] of [
        [AF.LINK_STATE, 'link-state', 'Link-State', 71],
        [AF.LINK_STATE_VPN, 'link-state-vpn', 'Link-State VPN', 72]
    ]) {
        test(`${label} advertises SRv6 SIDs, updates their behavior and withdraws the exact descriptors`, async ({
            page
        }) => {
            await page.setViewportSize({ width: 1640, height: 1000 });
            await startPeer(page, controller, { family, clientFamily });
            await page.getByRole('tab', { name: `${label}路由`, exact: true }).click();
            const control = name => page.getByTestId(`bgp-${clientFamily}-${name}`);
            const field = name => control(`route-${name}-input`);
            await expect(control('generate-routes-button')).toBeEnabled();
            const group = await control('route-workspace').getAttribute('data-active-group-id');
            const nlri = control(`tree-nlri-${group}`);
            await nlri.click();
            await control('route-routeType-select').click();
            await page.getByRole('option', { name: 'Type 6 · SRv6 SID', exact: true }).click();
            await field('lsSid').fill('2001:db8:100::f');
            await field('count').fill('2');
            await field('mtId').fill('2');
            if (safi === 72) await field('rd').fill('65000:42');
            await expect(control('nlri-preview')).toContainText('2001:db8:100::10');
            await control('tree-field-endpointBehavior').click();
            await field('algorithm').fill('128');
            await field('sidStructure').fill('32/16/16/0');
            await control('save-workspace-button').click();
            await expect(page.locator('.workspace-save-state')).toHaveText('已保存');
            await page.reload();
            await nlri.click();
            await expect(field('lsSid')).toHaveValue('2001:db8:100::f');
            const mark = controller.getClientUpdates().length;
            await control('generate-routes-button').click();
            const packets = await announced(controller, mark, 16388, safi, 2);
            const routes = packets.flatMap(packet => packet.mpReach.nlri);
            expect(routes.map(route => route.lsSid).sort()).toEqual(['2001:db8:100::10', '2001:db8:100::f']);
            for (const route of routes) {
                expect(route).toMatchObject({ routeType: 6, protocolId: 6, mtId: 2 });
                if (safi === 72) expect(route.rd).toBe('65000:42');
            }
            for (const packet of packets) {
                expect(packet.valid, packet.error).toBe(true);
                expect(packet.pathAttributes.find(a => a.typeCode === 29).valueHex).toBe(
                    '04e200040001008004e4000420101000'
                );
                expect(packet.pathAttributes.some(a => a.typeCode === 40)).toBe(false);
            }
            const table = control('route-table');
            await expect(table).toContainText('2001:db8:100::10');
            await closeToasts(page);
            await page.screenshot({ path: test.info().outputPath(`bgp-${clientFamily}-srv6.png`), fullPage: true });
            await table
                .getByRole('row')
                .filter({ hasText: '2001:db8:100::f' })
                .getByRole('button', { name: '详情' })
                .click();
            await expect(page.getByTestId('bgp-route-detail-attributes')).toContainText('SRv6 Endpoint Behavior');
            await expect(page.getByTestId('bgp-route-detail-attributes')).toContainText('SRv6 SID Structure');
            await page.keyboard.press('Escape');
            const nextMark = controller.getClientUpdates().length;
            await control('tree-field-endpointBehavior').click();
            await control('route-endpointBehavior-select').click();
            await page.getByRole('option', { name: '5 · End.X', exact: true }).click();
            await control('generate-routes-button').click();
            const changed = await announced(controller, nextMark, 16388, safi, 2);
            expect(changed[0].pathAttributes.find(a => a.typeCode === 29).valueHex).toBe(
                '04e200040005008004e4000420101000'
            );
            expect(updates(controller, nextMark, 16388, safi, true)).toHaveLength(0);
            expect((await snapshot(controller, family)).total).toBe(2);
            await control(`tree-group-${group}`).click({ button: 'right' });
            await control('withdraw-group-button').click();
            const removed = await withdrawn(controller, nextMark, 16388, safi, 2);
            expect(removed.flatMap(packet => packet.mpUnreach.withdrawnRoutes.map(r => r.rawNlri)).sort()).toEqual(
                routes.map(r => r.rawNlri).sort()
            );
        });

        test(`${label} generates, displays and withdraws IPv6 prefix NLRIs over TCP`, async ({ page }) => {
            await page.setViewportSize({ width: 1536, height: 960 });
            await startPeer(page, controller, { family, clientFamily });
            const open = await controller.waitForClientEvent(
                'received-packet',
                packet => packet.type === BgpConst.BGP_PACKET_TYPE.OPEN
            );
            expect(open.capabilities).toContainEqual(expect.objectContaining({ code: 1, afi: 16388, safi }));
            await page.getByRole('tab', { name: `${label}路由`, exact: true }).click();
            const control = name => page.getByTestId(`bgp-${clientFamily}-${name}`);
            const field = name => control(`route-${name}-input`);
            await expect(control('generate-routes-button')).toBeEnabled();
            const group = await control('route-workspace').getAttribute('data-active-group-id');
            const nlri = control(`tree-nlri-${group}`);
            await nlri.click();
            await control('route-routeType-select').click();
            await page.getByRole('option', { name: 'Type 4 · IPv6 Prefix', exact: true }).click();
            await control('route-protocolId-select').click();
            await page.getByRole('option', { name: 'OSPFv3', exact: true }).click();
            await field('count').fill('2');
            await field('identifier').fill('18446744073709551615');
            await field('prefix').fill('2001:db8:10::');
            if (safi === 72) await field('rd').fill('65000:42');
            await expect(control('nlri-preview')).toContainText('2001:db8:10:1::');
            await control('save-workspace-button').click();
            await expect(page.locator('.workspace-save-state')).toHaveText('已保存');
            await page.reload();
            await nlri.click();
            await expect(field('prefix')).toHaveValue('2001:db8:10::');
            const mark = controller.getClientUpdates().length;
            await control('generate-routes-button').click();
            const packets = await announced(controller, mark, 16388, safi, 2);
            for (const packet of packets) {
                expect(packet.valid, packet.error).toBe(true);
                expect(packet.mpReach.nextHopLength).toBe(safi === 72 ? 12 : 4);
                expect(packet.pathAttributes.find(a => a.typeCode === 29).valueHex).toBe('048300040000000a');
            }
            const received = packets.flatMap(packet => packet.mpReach.nlri);
            for (const route of received) {
                expect(route).toMatchObject({
                    routeType: 4,
                    length: 64,
                    protocolId: 6,
                    identifier: '0xffffffffffffffff'
                });
                if (safi === 72) expect(route.rd).toBe('65000:42');
            }
            const table = control('route-table');
            await expect(table).toContainText('2001:db8:10:1::/64');
            await closeToasts(page);
            await page.screenshot({ path: test.info().outputPath(`bgp-${clientFamily}.png`), fullPage: true });
            const row = table.getByRole('row').filter({ hasText: '2001:db8:10::/64' });
            await row.getByRole('button', { name: '详情' }).click();
            await expect(page.getByTestId('bgp-route-detail-prefix')).toContainText('2001:db8:10::/64');
            await expect(page.getByTestId('bgp-route-detail-attributes')).toContainText('Prefix Metric');
            await page.keyboard.press('Escape');
            await row.getByRole('button', { name: '删除' }).click();
            await withdrawn(controller, mark, 16388, safi, 1);
            await expect(row).toHaveCount(0);
            await control(`tree-group-${group}`).click({ button: 'right' });
            await control('withdraw-group-button').click();
            const withdrawals = await withdrawn(controller, mark, 16388, safi, 2);
            expect(
                withdrawals.flatMap(packet => packet.mpUnreach.withdrawnRoutes.map(route => route.rawNlri)).sort()
            ).toEqual(received.map(route => route.rawNlri).sort());
            expect((await snapshot(controller, family)).total).toBe(0);
        });
    }

    test('Link-State encodes SRv6 topology attributes and BGP EPE in UPDATEs', async ({ page }) => {
        await page.setViewportSize({ width: 1640, height: 1000 });
        await startPeer(page, controller, { family: AF.LINK_STATE, clientFamily: 'link-state' });
        await page.getByRole('tab', { name: 'Link-State路由', exact: true }).click();
        const control = name => page.getByTestId(`bgp-link-state-${name}`);
        const field = name => control(`route-${name}-input`);
        await expect(control('generate-routes-button')).toBeEnabled();
        const group = await control('route-workspace').getAttribute('data-active-group-id');
        const nlri = control(`tree-nlri-${group}`);
        const select = async (key, name) => {
            await control(`route-${key}-select`).click();
            await page.getByRole('option', { name, exact: true }).click();
        };
        const send = async count => {
            const mark = controller.getClientUpdates().length;
            await control('generate-routes-button').click();
            const packets = await announced(controller, mark, 16388, 71, count);
            for (const packet of packets) expect(packet.valid, packet.error).toBe(true);
            await closeToasts(page);
            return packets.map(packet => packet.pathAttributes.find(a => a.typeCode === 29).valueHex);
        };
        await nlri.click();
        await select('protocolId', 'OSPFv3');
        await control('tree-field-capabilityFlags').click();
        await field('capabilityFlags').fill('0');
        await control('tree-field-msd').click();
        await field('msd').fill('41:8,45:4');
        expect(await send(1)).toEqual(['010a000429082d04040e000400000000']);
        await nlri.click();
        await select('routeType', 'Type 2 · Link');
        await field('count').fill('2');
        await control('tree-field-endXSid').click();
        await field('endXSid').fill('2001:db8:2::1');
        await field('sidStructure').fill('32/16/16/0');
        const endX = await send(2);
        expect(endX).toHaveLength(2);
        for (const last of ['01', '02'])
            expect(
                endX.some(value =>
                    value.endsWith('0452001e00050000000020010db80002000000000000000000' + last + '04e4000420101000')
                )
            ).toBe(true);
        await nlri.click();
        await select('routeType', 'Type 4 · IPv6 Prefix');
        await field('count').fill('1');
        await control('tree-field-locatorMetric').click();
        await field('locatorMetric').fill('25');
        expect((await send(1))[0]).toContain('048a00080000000000000019');
        await nlri.click();
        await select('routeType', 'Type 6 · SRv6 SID');
        await select('protocolId', 'BGP EPE');
        await control('tree-field-endpointBehavior').click();
        await field('peerAs').fill('65002');
        await field('peerBgpId').fill('192.0.2.2');
        expect((await send(1))[0]).toContain('04e200040005000004e3000c000000000000fdeac0000202');
    });

    test('Link-State reports a candidate path with an ordered SRv6 segment list and Binding SID', async ({ page }) => {
        await page.setViewportSize({ width: 1640, height: 1000 });
        await startPeer(page, controller, { family: AF.LINK_STATE, clientFamily: 'link-state' });
        await page.getByRole('tab', { name: 'Link-State路由', exact: true }).click();
        const control = name => page.getByTestId(`bgp-link-state-${name}`);
        const field = name => control(`route-${name}-input`);
        await expect(control('generate-routes-button')).toBeEnabled();
        const group = await control('route-workspace').getAttribute('data-active-group-id');
        await control(`tree-nlri-${group}`).click();
        await control('route-routeType-select').click();
        await page.getByRole('option', { name: 'Type 5 · SR Policy Candidate Path', exact: true }).click();
        await field('endpoint').fill('2001:db8:1::1');
        await field('count').fill('2');
        await expect(control('nlri-preview')).toContainText('2001:db8:1::1');
        await control('tree-field-preference').click();
        await field('preference').fill('200');
        await field('policyName').fill('regional');
        await field('segments').fill('2001:db8:2::1,2001:db8:1::1');
        await field('bindingSid').fill('2001:db8:f::1');
        const mark = controller.getClientUpdates().length;
        await control('generate-routes-button').click();
        const packets = await announced(controller, mark, 16388, 71, 2);
        const routes = packets.flatMap(packet => packet.mpReach.nlri);
        for (const route of routes) expect(route).toMatchObject({ routeType: 5, protocolId: 9 });
        expect(routes.map(r => r.rawNlri.slice(-8)).sort()).toEqual(['00000001', '00000002']);
        const attributes = packets[0].pathAttributes.find(a => a.typeCode === 29).valueHex;
        expect(attributes).toContain('04b2000880001800000000c8');
        expect(attributes).toContain(
            '04b600150200f00020010db80002000000000000000000010004b600150200f00020010db800010000000000000000000100'
        );
        expect(attributes).toContain('04bc00248000000020010db8000f00000000000000000001');
        await expect(control('route-table')).toContainText('2001:db8:1::1');
        await control(`tree-group-${group}`).click({ button: 'right' });
        await control('withdraw-group-button').click();
        const removed = await withdrawn(controller, mark, 16388, 71, 2);
        expect(removed.flatMap(packet => packet.mpUnreach.withdrawnRoutes.map(r => r.rawNlri)).sort()).toEqual(
            routes.map(r => r.rawNlri).sort()
        );
    });

    test('IPv4 SR Policy previews and advertises 96-bit endpoints, replaces MPLS with SRv6, then withdraws', async ({
        page
    }) => {
        const family = AF.IPV4_SR_POLICY;
        controller.setBgpPort(await BgpE2eController.getFreePort());
        const selectFamily = async testId => {
            await page.getByTestId(testId).click();
            await page.getByRole('option', { name: 'IPv4 SR Policy', exact: true }).click();
            await page.keyboard.press('Escape');
        };
        await page.getByTestId('bgp-local-as-input').fill('65000');
        await selectFamily('bgp-address-family-select');
        await page.getByTestId('bgp-start-button').click();
        await expect(page.getByTestId('bgp-stop-button')).toBeEnabled();
        await page.getByRole('tab', { name: '邻居配置', exact: true }).click();
        await page.getByTestId('bgp-ipv4-peer-ip-input').fill('127.0.0.1');
        await page.getByTestId('bgp-ipv4-peer-as-input').fill('65000');
        await selectFamily('bgp-ipv4-peer-address-family-select');
        await page.getByTestId('bgp-config-ipv4-peer-button').click();
        await expect
            .poll(async () => (await controller.invokeWorker('getPeerInfo', null)).data[family]?.length)
            .toBe(1);
        await controller.startMockClient({
            localAs: 65000,
            routerId: '192.0.2.20',
            addressFamilies: ['ipv4-sr-policy']
        });
        const open = await controller.waitForClientEvent(
            'received-packet',
            packet => packet.type === BgpConst.BGP_PACKET_TYPE.OPEN
        );
        expect(open.capabilities).toContainEqual(expect.objectContaining({ code: 1, afi: 1, safi: 73 }));
        await controller.waitForPeerState('127.0.0.1', 'Established', 10000, family);

        await page.getByRole('tab', { name: 'IPv4 SR Policy', exact: true }).click();
        const control = name => page.getByTestId(`bgp-ipv4-sr-policy-${name}`);
        const field = (name, part = 'input') => control(`route-${name}-${part}`);
        const generateRoutes = control('generate-routes-button');
        await expect(generateRoutes).toBeEnabled();
        const groupId = await control('route-workspace').getAttribute('data-active-group-id');
        const nlri = control(`tree-nlri-${groupId}`);
        await nlri.click();
        await field('count').fill('2');
        await field('distinguisher').fill('17');
        await field('distinguisher', 'mode').click();
        await page.getByRole('option', { name: '固定', exact: true }).click();
        await field('color').fill('70');
        await field('endpoint').fill('198.51.100.9');
        await field('endpoint', 'mode').click();
        await page.getByRole('option', { name: '递增', exact: true }).click();
        const hosts = ['198.51.100.9', '198.51.100.10'];
        const preview = control('nlri-preview').locator('tbody tr');
        for (const [i, host] of hosts.entries())
            await expect(preview.nth(i).locator('td')).toHaveText(['17', '70', host]);
        await control('tree-attribute-mpNextHop').click();
        await control('attribute-mode-select').click();
        await page.getByRole('option', { name: '固定值', exact: true }).click();
        await control('attribute-value-input').fill('192.0.2.200');
        await control('tree-tunnel').click();
        await field('preference').fill('200');
        await field('weight').fill('9');
        await field('bindingSid').fill('16000');
        await field('sid-0').fill('1048575');
        await control('add-sid').click();
        await field('sid-1').fill('16001');
        await control('save-workspace-button').click();
        await expect(page.locator('.workspace-save-state')).toHaveText('已保存');
        await page.reload();
        await nlri.click();
        await expect(field('endpoint')).toHaveValue(hosts[0]);
        await control('tree-tunnel').click();
        await expect(field('bindingSid')).toHaveValue('16000');
        await expect(field('sid-0')).toHaveValue('1048575');
        await expect(field('sid-1')).toHaveValue('16001');

        const keys = hosts.map(host => `sr-policy:17:70:${host}`);
        const table = control('route-table');
        const verifyAnnouncement = async (mark, tunnelHex) => {
            const packets = await announced(controller, mark, 1, 73, 2);
            const received = packets.flatMap(packet => packet.mpReach.nlri);
            expect(received.map(route => route.length)).toEqual([96, 96]);
            expect(received.map(route => route.prefix).sort()).toEqual([...keys].sort());
            for (const packet of packets) {
                expect(packet.valid, packet.error).toBe(true);
                expect(packet.mpReach).toMatchObject({ nextHopLength: 4, nextHop: '192.0.2.200' });
                expect(packet.pathAttributes.find(attribute => attribute.typeCode === 23).valueHex).toBe(tunnelHex);
            }
            for (const key of keys) await expect(table.getByText(key, { exact: true })).toBeVisible();
        };
        let mark = controller.getClientUpdates().length;
        await generateRoutes.click();
        const preference = '0c060000000000c8';
        const weight = '0906000000000009';
        await verifyAnnouncement(
            mark,
            '000f002c' + preference + '0d06000003e80000' + '80001900' + weight + '01060000fffff0ff0106000003e810ff'
        );
        await closeToasts(page);
        await page.setViewportSize({ width: 1536, height: 960 });
        await page.screenshot({ path: test.info().outputPath('bgp-ipv4-sr-policy.png'), fullPage: true });

        mark = controller.getClientUpdates().length;
        await field('sid-0').fill('2001:db8:1::1');
        await generateRoutes.click();
        await expect(field('sid-0')).toHaveAttribute('aria-invalid', 'true');
        expect(controller.getClientUpdates().slice(mark)).toEqual([]);
        expect((await snapshot(controller, family)).total).toBe(2);
        await closeToasts(page);
        await field('segmentType', 'select').click();
        await page.getByRole('option', { name: 'SRv6 SID（Type B）', exact: true }).click();
        await expect(field('sid-0')).toHaveValue('2001:db8:1::1');
        await control('add-sid').click();
        await field('sid-1').fill('2001:db8:1::2');
        await field('bindingSid').fill('2001:db8:99::1');
        await generateRoutes.click();
        const srBinding = '1412000020010db8009900000000000000000001';
        const sid1 = '0d12000020010db8000100000000000000000001';
        const sid2 = '0d12000020010db8000100000000000000000002';
        await verifyAnnouncement(mark, '000f0050' + preference + srBinding + '80003100' + weight + sid1 + sid2);
        expect(updates(controller, mark, 1, 73, true)).toHaveLength(0);

        await closeToasts(page);
        mark = controller.getClientUpdates().length;
        await table.getByRole('row').filter({ hasText: keys[0] }).getByRole('button', { name: '删除' }).click();
        const solo = await withdrawn(controller, mark, 1, 73, 1);
        expect(solo[0].mpUnreach.withdrawnRoutes[0]).toMatchObject({ length: 96, prefix: keys[0] });
        await expect(table.getByText(keys[0], { exact: true })).toHaveCount(0);
        mark = controller.getClientUpdates().length;
        await control(`tree-group-${groupId}`).click({ button: 'right' });
        await control('withdraw-group-button').click();
        const remainder = await withdrawn(controller, mark, 1, 73, 1);
        expect(remainder[0].mpUnreach.withdrawnRoutes[0]).toMatchObject({ length: 96, prefix: keys[1] });
        expect((await snapshot(controller, family)).total).toBe(0);
    });

    test('IPv6 SR Policy edits and withdraws candidate paths over the negotiated TCP session', async ({ page }) => {
        const family = AF.IPV6_SR_POLICY;
        await expect(page.getByTestId('bgp-config-page')).toBeVisible();
        await startPeer(page, controller, { family, clientFamily: 'ipv6-sr-policy' });
        await page.getByRole('tab', { name: 'IPv6 SR Policy', exact: true }).click();
        const prefix = 'bgp-ipv6-sr-policy';
        const field = name => page.getByTestId(`${prefix}-route-${name}-input`);
        const table = page.getByTestId(`${prefix}-route-table`);
        const generateRoutes = page.getByTestId(`${prefix}-generate-routes-button`);
        await expect(generateRoutes).toBeEnabled();
        const groupId = await page.getByTestId(`${prefix}-route-workspace`).getAttribute('data-active-group-id');
        const node = key => page.getByTestId(`${prefix}-tree-${key}`);
        const treeItem = key => page.getByRole('treeitem').filter({ has: node(key) });
        const setExpanded = async (key, expanded) => {
            const item = treeItem(key);
            if ((await item.getAttribute('aria-expanded')) !== String(expanded)) {
                await item.locator('button.nn-tree-switcher').click();
            }
            await expect(item).toHaveAttribute('aria-expanded', String(expanded));
        };
        const addSid = page.getByTestId(`${prefix}-add-sid`);
        const removeFirstSid = page.getByTestId(`${prefix}-remove-sid-0`);
        const nlri = `nlri-${groupId}`;
        const attributes = `attributes-${groupId}`;
        await node(nlri).click();
        for (const key of ['distinguisher', 'color', 'endpoint']) {
            await expect(node(`field-${key}`)).toHaveCount(0);
            await expect(field(key)).toBeVisible();
        }
        await expect(field('count')).toBeVisible();
        await setExpanded(attributes, false);
        await expect(node('tunnel')).toHaveCount(0);
        await expect(field('count')).toBeVisible();
        await setExpanded(attributes, true);
        for (const key of ['policy', 'preference', 'bindingSid', 'segmentList', 'weight', 'sid-0'])
            await expect(node(key)).toHaveCount(0);
        await field('count').fill('2');
        await field('distinguisher').fill('11');
        await field('color').fill('70');
        await field('endpoint').fill('2001:db8:42::1');
        await node('tunnel').click();
        await field('preference').fill('200');
        await field('bindingSid').fill('2001:db8:99::1');
        await field('weight').fill('1');
        await removeFirstSid.click();
        await node(nlri).click();
        await generateRoutes.click();
        await expect(treeItem('tunnel')).toHaveAttribute('aria-selected', 'true');
        await expect(page.getByRole('alert').filter({ hasText: '请至少填写一个段' })).toBeVisible();
        await expect(addSid).toBeFocused();
        await closeToasts(page);
        await addSid.click();
        await field('sid-0').fill('2001:db8:b::2');
        await addSid.click();
        await field('sid-1').fill('2001:db8:a::1');
        await page.getByTestId(`${prefix}-move-sid-up-1`).click();
        await expect(field('sid-0')).toHaveValue('2001:db8:a::1');
        await page.getByTestId(`${prefix}-save-workspace-button`).click();
        await expect(page.locator('.workspace-save-state')).toContainText('已保存');
        await page.reload();
        await node(nlri).click();
        await expect(field('count')).toHaveValue('2');
        await setExpanded(attributes, true);
        await node('tunnel').click();
        await expect(field('preference')).toHaveValue('200');
        await expect(field('bindingSid')).toHaveValue('2001:db8:99::1');
        await expect(field('weight')).toHaveValue('1');
        await expect(field('sid-0')).toHaveValue('2001:db8:a::1');
        await expect(field('sid-1')).toHaveValue('2001:db8:b::2');

        const mark = controller.getClientUpdates().length;
        await field('sid-1').fill('192.0.2.1');
        await node(nlri).click();
        await setExpanded(attributes, false);
        await generateRoutes.click();
        await expect(treeItem('tunnel')).toHaveAttribute('aria-selected', 'true');
        await expect(field('sid-1')).toHaveAttribute('aria-invalid', 'true');
        await expect(field('sid-1')).toBeFocused();
        expect(updates(controller, mark, 2, 73)).toHaveLength(0);
        await field('sid-1').fill('2001:db8:b::2');
        await closeToasts(page);
        await generateRoutes.click();
        const packets = await announced(controller, mark, 2, 73, 2);
        const sidA = '0d12000020010db8000a00000000000000000001';
        const sidB = '0d12000020010db8000b00000000000000000002';
        const sidC = '0d12000020010db8000c00000000000000000003';
        const tunnelValue = (preferenceHex, sid1, sid2) =>
            '000f0050' +
            '0c060000' +
            preferenceHex +
            '1412000020010db8009900000000000000000001' +
            '80003100' +
            '0906000000000001' +
            sid1 +
            sid2;
        for (const packet of packets) {
            expect(packet.valid, packet.error).toBe(true);
            expect(packet.pathAttributes.find(attr => attr.typeCode === 8).valueHex).toBe('ffffff02');
            expect(packet.pathAttributes.find(attr => attr.typeCode === 23).valueHex).toBe(
                tunnelValue('000000c8', sidA, sidB)
            );
        }
        const identities = packets.flatMap(packet => packet.mpReach.nlri.map(route => route.prefix)).sort();
        expect(identities).toEqual(['sr-policy:11:70:2001:db8:42::1', 'sr-policy:12:70:2001:db8:42::1']);
        await expect(table.getByText('2001:db8:a::1 → 2001:db8:b::2', { exact: true })).toHaveCount(2);
        await closeToasts(page);
        await page.setViewportSize({ width: 1536, height: 960 });
        await page.screenshot({ path: test.info().outputPath('bgp-ipv6-sr-policy-tunnel.png'), fullPage: true });
        await node(nlri).click();
        await expect(field('color')).toHaveValue('70');
        await expect(field('endpoint')).toHaveValue('2001:db8:42::1');

        const replaceMark = controller.getClientUpdates().length;
        await node('tunnel').click();
        await field('preference').fill('250');
        await removeFirstSid.click();
        await addSid.click();
        await field('sid-1').fill('2001:db8:c::3');
        await generateRoutes.click();
        const replacements = await announced(controller, replaceMark, 2, 73, 2);
        for (const packet of replacements)
            expect(packet.pathAttributes.find(attr => attr.typeCode === 23).valueHex).toBe(
                tunnelValue('000000fa', sidB, sidC)
            );
        expect(updates(controller, replaceMark, 2, 73, true)).toHaveLength(0);
        await expect(table.getByText('250', { exact: true })).toHaveCount(2);
        const withdrawMark = controller.getClientUpdates().length;
        const result = await page.evaluate(id => window.bgpApi.withdrawRouteGroup({ groupId: id }), groupId);
        expect(result.data.deleted).toBe(2);
        const withdrawals = await withdrawn(controller, withdrawMark, 2, 73, 2);
        expect(
            withdrawals.flatMap(packet => packet.mpUnreach.withdrawnRoutes.map(route => route.prefix)).sort()
        ).toEqual(identities);
        expect((await snapshot(controller, family)).total).toBe(0);
    });

    test('IPv6 SR Policy previews and advertises six combinations from independent NLRI field counters', async ({
        page
    }) => {
        const family = AF.IPV6_SR_POLICY;
        await expect(page.getByTestId('bgp-config-page')).toBeVisible();
        await startPeer(page, controller, { family, clientFamily: 'ipv6-sr-policy' });
        await page.getByRole('tab', { name: 'IPv6 SR Policy', exact: true }).click();
        const control = name => page.getByTestId(`bgp-ipv6-sr-policy-${name}`);
        const field = (name, part = 'input') => control(`route-${name}-${part}`);
        const setMode = async (name, mode) => {
            await field(name, 'mode').click();
            await page.getByRole('option', { name: mode, exact: true }).click();
        };
        const generateRoutes = control('generate-routes-button');
        await expect(generateRoutes).toBeEnabled();
        const workspace = control('route-workspace');
        const groupId = await workspace.getAttribute('data-active-group-id');
        const nlri = control(`tree-nlri-${groupId}`);
        await nlri.click();
        await field('count').fill('6');
        await field('distinguisher').fill('1');
        await setMode('distinguisher', '固定');
        await field('color').fill('100');
        await setMode('color', '递增');
        await field('color', 'step').fill('100');
        await field('color', 'advanced').click();
        await field('color', 'repeat').fill('3');
        await field('color', 'cycle').fill('2');
        await field('endpoint').fill('2001:db8::1');
        await setMode('endpoint', '递增');
        await field('endpoint', 'advanced').click();
        await field('endpoint', 'cycle').fill('3');

        const rows = [100, 200].flatMap(color => [1, 2, 3].map(last => ['1', String(color), `2001:db8::${last}`]));
        const keys = rows.map(row => `sr-policy:${row.join(':')}`);
        const preview = control('nlri-preview');
        const togglePreview = control('toggle-nlri-preview');
        const previewRows = preview.locator('tbody tr');
        const checkPreview = async (expected = rows) => {
            await expect(preview).toBeVisible();
            await expect(togglePreview).toHaveAttribute('aria-expanded', 'true');
            await expect(previewRows).toHaveCount(expected.length);
            for (const [i, row] of expected.entries()) await expect(previewRows.nth(i).locator('td')).toHaveText(row);
        };
        await page.setViewportSize({ width: 1536, height: 960 });
        const tree = workspace.getByRole('complementary', { name: '路由配置树' });
        const treeWidth = (await tree.boundingBox()).width;
        const checkLayout = async () => {
            expect((await tree.boundingBox()).width).toBeCloseTo(treeWidth, 0);
            const previewBox = await preview.boundingBox();
            const workspaceBox = await workspace.boundingBox();
            expect(Math.abs(previewBox.x + previewBox.width - workspaceBox.x - workspaceBox.width)).toBeLessThanOrEqual(
                2
            );
        };
        const editor = workspace.getByRole('region', { name: '选中节点配置' });
        await checkPreview();
        await control('save-workspace-button').click();
        await expect(page.locator('.workspace-save-state')).toHaveText('已保存');
        await page.reload();
        await expect(generateRoutes).toBeEnabled();
        await nlri.click();
        await expect(field('count')).toHaveValue('6');
        await checkPreview();
        await control(`tree-group-${groupId}`).click();
        await expect(control('route-group-name')).toBeVisible();
        await expect(field('count')).toBeHidden();
        await checkPreview();
        await checkLayout();
        await control(`tree-attributes-${groupId}`).click();
        await expect(editor.locator('input, textarea, button')).toHaveCount(0);
        await checkPreview();
        await checkLayout();
        await expect(control(`tree-mp-nlri-${groupId}`)).toHaveCount(0);
        const mpNextHop = control('tree-attribute-mpNextHop');
        await expect(mpNextHop).toHaveAttribute('data-rule-section', 'attributes');
        await mpNextHop.click();
        await expect(editor.locator('.node-editor-breadcrumb strong')).toHaveText('Path Attributes / MP Next Hop');
        await control('attribute-mode-select').click();
        await page.getByRole('option', { name: '固定值', exact: true }).click();
        await control('attribute-value-input').fill('2001:db8::200');
        await checkPreview();
        await control('tree-tunnel').click();
        await expect(field('preference')).toBeVisible();
        await expect(field('bindingSid')).toBeVisible();
        await expect(field('sid-0')).toBeVisible();
        await checkPreview();
        const expandedEditorWidth = (await editor.boundingBox()).width;
        const expandedPreviewWidth = (await preview.boundingBox()).width;
        await togglePreview.focus();
        await togglePreview.press('Enter');
        await expect(togglePreview).toHaveAttribute('aria-expanded', 'false');
        await expect(preview.locator('table')).toBeHidden();
        expect((await editor.boundingBox()).width).toBeGreaterThan(expandedEditorWidth);
        expect((await preview.boundingBox()).width).toBeLessThan(expandedPreviewWidth);
        await checkLayout();
        await nlri.click();
        await expect(togglePreview).toHaveAttribute('aria-expanded', 'false');
        await checkLayout();
        await togglePreview.click();
        await checkPreview();
        await page.setViewportSize({ width: 1440, height: 960 });
        await checkLayout();
        await page.setViewportSize({ width: 1536, height: 960 });

        const mark = controller.getClientUpdates().length;
        await generateRoutes.click();
        const received = await announced(controller, mark, 2, 73, 6);
        for (const update of received)
            expect(update.mpReach).toMatchObject({ nextHopLength: 16, nextHop: '2001:db8::200' });
        expect(received.flatMap(update => update.mpReach.nlri.map(route => route.prefix)).sort()).toEqual(keys);
        const table = control('route-table');
        for (const key of keys) await expect(table.getByText(key, { exact: true })).toBeVisible();
        await closeToasts(page);
        await nlri.click();
        if ((await field('color', 'advanced').getAttribute('aria-expanded')) === 'false')
            await field('color', 'advanced').click();
        await expect(field('color', 'repeat')).toHaveValue('3');
        await expect(field('color', 'cycle')).toHaveValue('2');
        await checkPreview();
        const previewBox = await control('nlri-preview').boundingBox();
        const inputBox = await field('color').boundingBox();
        expect(previewBox.x).toBeGreaterThanOrEqual(inputBox.x + inputBox.width);
        await page.screenshot({ path: test.info().outputPath('bgp-route-ipv6-sr-policy.png'), fullPage: true });

        const replaceMark = controller.getClientUpdates().length;
        await nlri.click();
        await field('count').fill('7');
        await control('tree-tunnel').click();
        await generateRoutes.click();
        await expect(page.getByText('请检查路由配置信息是否正确', { exact: true })).toBeVisible();
        await expect(field('count')).toHaveValue('7');
        await expect(preview).toContainText('NLRI 重复');
        expect(updates(controller, replaceMark, 2, 73)).toEqual([]);
        expect(updates(controller, replaceMark, 2, 73, true)).toEqual([]);
        expect((await snapshot(controller, family)).total).toBe(6);
        await closeToasts(page);
        await field('count').fill('6');
        await field('color', 'step').fill('200');
        await generateRoutes.click();
        const replacements = await announced(controller, replaceMark, 2, 73, 6);
        const changedKeys = keys.map(key => key.replace('sr-policy:1:200:', 'sr-policy:1:300:'));
        expect(replacements.flatMap(update => update.mpReach.nlri.map(route => route.prefix)).sort()).toEqual(
            changedKeys
        );
        const retired = await withdrawn(controller, replaceMark, 2, 73, 3);
        expect(retired.flatMap(update => update.mpUnreach.withdrawnRoutes.map(route => route.prefix)).sort()).toEqual(
            keys.slice(3)
        );

        const withdrawMark = controller.getClientUpdates().length;
        await control(`tree-group-${groupId}`).click({ button: 'right' });
        await control('withdraw-group-button').click();
        const removed = await withdrawn(controller, withdrawMark, 2, 73, 6);
        expect(removed.flatMap(update => update.mpUnreach.withdrawnRoutes.map(route => route.prefix)).sort()).toEqual(
            changedKeys
        );
        expect((await snapshot(controller, family)).total).toBe(0);

        await togglePreview.click();
        await control('add-group-button').click();
        await expect(workspace).not.toHaveAttribute('data-active-group-id', groupId);
        const addedId = await workspace.getAttribute('data-active-group-id');
        await expect(control('route-group-name')).toBeVisible();
        await expect(togglePreview).toHaveAttribute('aria-expanded', 'false');
        await checkLayout();
        await togglePreview.click();
        await checkPreview([rows[0]]);
        await control(`tree-nlri-${addedId}`).click();
        await checkPreview([rows[0]]);
        await nlri.click();
        await checkPreview(
            rows.map(([distinguisher, color, endpoint]) => [distinguisher, color === '200' ? '300' : color, endpoint])
        );
    });

    test('IPv6 sends every ADD-PATH prefix with explicit MP next hop, SRv6 and independent repeated attributes', async ({
        page
    }) => {
        await startPeer(page, controller, { family: AF.IPV6_UNC, clientFamily: 'ipv6-unc', addPath: true });
        const config = groupConfig('ipv6-wire', AF.IPV6_UNC, {
            prefix: '2001:db8:600::1',
            mask: '128',
            count: 6,
            nlriPatterns: { prefix: { mode: 'increment', step: 1, repeat: 2 } },
            nlriRules: [
                { type: 'mpNextHop', mode: 'fixed', value: '2001:db8::200' },
                { type: 'addPath', mode: 'increment', start: 0, step: 1, cycle: 2 }
            ],
            attributeRules: [
                ...attributes,
                { type: 'srPolicy', mode: 'fixed', value: { segments: [16000] } },
                {
                    type: 'srv6',
                    mode: 'fixed',
                    value: '2001:db8:880::1',
                    endpointBehavior: 18,
                    locatorBlockLength: 48,
                    locatorNodeLength: 16,
                    functionLength: 16,
                    argumentLength: 0,
                    transpositionLength: 0,
                    transpositionOffset: 0
                }
            ]
        });
        const mark = controller.getClientUpdates().length;
        await generate(page, 'generateIpv6Routes', config);
        const packets = await announced(controller, mark, 2, 1, 6);
        const nlri = packets.flatMap(update => update.mpReach.nlri);
        expect(nlri.map(route => `${route.prefix}#${route.pathId}`).sort()).toEqual([
            '2001:db8:600::1#0',
            '2001:db8:600::1#1',
            '2001:db8:600::2#0',
            '2001:db8:600::2#1',
            '2001:db8:600::3#0',
            '2001:db8:600::3#1'
        ]);
        for (const update of packets) {
            expect(update.mpReach.nextHop).toBe('2001:db8::200');
            expect(update.mpReach.nextHopLength).toBe(16);
            expect(medValues(update)).toHaveLength(2);
            expect(medValues(update)[1]).toBe(99);
            expect(update.pathAttributes.find(attr => attr.typeCode === 23).valueHex).toBe(
                '000f000c800009000106000003e800ff'
            );
            expect(update.prefixSid.srv6Services[0].sidInfos[0]).toMatchObject({
                sid: '2001:db8:880::1',
                endpointBehavior: 18
            });
        }
        const rows = await snapshot(controller, AF.IPV6_UNC);
        expect(rows.total).toBe(6);
        expect(rows.list.every(route => route.mpNextHop === '2001:db8::200')).toBe(true);
        const replaceMark = controller.getClientUpdates().length;
        await generate(page, 'generateIpv6Routes', { ...config, attributeRules: attributes });
        const replacements = await announced(controller, replaceMark, 2, 1, 6);
        for (const update of replacements)
            expect(update.pathAttributes.some(attr => [23, 40].includes(attr.typeCode))).toBe(false);
        expect(updates(controller, replaceMark, 2, 1, true)).toHaveLength(0);
        const withdrawalMark = controller.getClientUpdates().length;
        const result = await page.evaluate(() => window.bgpApi.withdrawRouteGroup({ groupId: 'ipv6-wire' }));
        expect(result.data.deleted).toBe(6);
        await withdrawn(controller, withdrawalMark, 2, 1, 6);
        expect((await snapshot(controller, AF.IPV6_UNC)).total).toBe(0);
    });

    for (const profile of profiles) {
        test(`${profile.clientFamily} keeps DQPN and BSID separate while replacing the generated snapshot`, async ({
            page
        }) => {
            await startPeer(page, controller, profile);
            const config = groupConfig(`${profile.clientFamily}-wire`, profile.family, {
                prefix: profile.prefix,
                mask: profile.mask,
                routeGrowthMode: 'ip_dqpn',
                ipStep: 2,
                nlriRules: [
                    { type: 'dqpn', mode: 'increment', start: 7, step: 3 },
                    { type: 'bsid', mode: 'list', values: ['2001:db8::a', '2001:db8::b'] }
                ]
            });
            let mark = controller.getClientUpdates().length;
            await generate(page, profile.api, config);
            const packets = await announced(controller, mark, profile.afi, 241, 3);
            expect(
                packets
                    .flatMap(update => update.mpReach.nlri)
                    .map(route => route.dqpn)
                    .sort((a, b) => a - b)
            ).toEqual([7, 10, 13]);
            expect(new Set(packets.map(update => update.mpReach.nextHop))).toEqual(
                new Set(['2001:db8::a', '2001:db8::b'])
            );
            const rows = await snapshot(controller, profile.family);
            expect(rows.list.map(route => route.dqpn)).toEqual([7, 10, 13]);
            expect(rows.list.map(route => route.ip)).toEqual(
                profile.afi === 1
                    ? ['198.51.100.1', '198.51.100.3', '198.51.100.5']
                    : ['2001:db8:100::1', '2001:db8:100::3', '2001:db8:100::5']
            );
            mark = controller.getClientUpdates().length;
            await generate(page, profile.api, { ...config, routeGrowthMode: 'ip', count: 2, nlriRules: [] });
            const empty = await announced(controller, mark, profile.afi, 241, 2);
            await withdrawn(controller, mark, profile.afi, 241, 3);
            expect(empty.every(update => update.mpReach.nextHopLength === 0)).toBe(true);
            expect(
                empty
                    .flatMap(update => update.mpReach.nlri)
                    .every(route => route.dqpn === undefined || route.dqpn === null)
            ).toBe(true);
            const absent = await snapshot(controller, profile.family);
            expect(absent.total).toBe(2);
            expect(absent.list.every(route => route.dqpn === null && route.mpNextHop === null)).toBe(true);
            mark = controller.getClientUpdates().length;
            await generate(page, profile.api, {
                ...config,
                routeGrowthMode: 'dqpn',
                count: 2,
                nlriRules: [
                    { type: 'dqpn', mode: 'increment', start: 100, step: 1 },
                    { type: 'bsid', mode: 'auto' }
                ]
            });
            const automatic = await announced(controller, mark, profile.afi, 241, 2);
            expect(automatic.every(update => update.mpReach.nextHopLength === 16)).toBe(true);
            expect(
                automatic.every(update => ['::ffff:7f00:1', '::ffff:127.0.0.1'].includes(update.mpReach.nextHop))
            ).toBe(true);
            expect(automatic.flatMap(update => update.mpReach.nlri).map(route => route.prefix)).toEqual([
                profile.prefix,
                profile.prefix
            ]);
            const states = await page.evaluate(() => window.bgpApi.getRouteGroupStates());
            expect(states.data.groups).toEqual([expect.objectContaining({ groupId: config.groupId, routeCount: 2 })]);
        });
    }

    test('IPv6 QP range increments preserve fixed high bits with a fixed DQPN and reject overflow before sending', async ({
        page
    }) => {
        await startPeer(page, controller, { family: AF.IPV6_QP, clientFamily: 'ipv6-qp' });
        const count = 8;
        let previousRoutes;
        for (const [batch, ipRangeStartBit] of [64, 80, 92, 96, 112].entries()) {
            const prefix = `2001:db8:1234:${(0x5678 + batch).toString(16)}:9abc:def1:2345:fff0`;
            const config = groupConfig('ipv6-qp-range-wire', AF.IPV6_QP, {
                prefix,
                mask: 128,
                count,
                routeGrowthMode: 'ip',
                ipGenerationMode: 'rangeIncrement',
                ipRangeStartBit,
                ipStep: 2,
                nlriRules: [{ type: 'dqpn', mode: 'fixed', value: 1 }]
            });
            const mark = controller.getClientUpdates().length;
            await generate(page, 'generateIpv6QpRoutes', config);
            const packets = await announced(controller, mark, 2, 241, count);
            const wireRoutes = packets.flatMap(update => update.mpReach.nlri);
            const rows = await snapshot(controller, AF.IPV6_QP);
            expect(rows.total).toBe(count);
            expect(qpKeys(wireRoutes)).toEqual(qpKeys(rows.list));
            const expectedAddresses = Array.from({ length: count }, (_, index) =>
                (ipv6Bits(prefix) + BigInt(index * 2)).toString()
            ).sort();
            expect(wireRoutes.map(route => ipv6Bits(route.ip ?? route.prefix).toString()).sort()).toEqual(
                expectedAddresses
            );
            const hostBits = BigInt(128 - ipRangeStartBit);
            for (const route of rows.list) {
                expect(route.mask).toBe(128);
                expect(route.dqpn).toBe(1);
                expect(ipv6Bits(route.ip) >> hostBits).toBe(ipv6Bits(prefix) >> hostBits);
            }
            if (previousRoutes) {
                const withdrawals = await withdrawn(controller, mark, 2, 241, count);
                expect(qpKeys(withdrawals.flatMap(update => update.mpUnreach.withdrawnRoutes))).toEqual(
                    qpKeys(previousRoutes)
                );
            }
            previousRoutes = rows.list;

            if (ipRangeStartBit === 112) {
                const failureMark = controller.getClientUpdates().length;
                const overflow = await page.evaluate(payload => window.bgpApi.generateIpv6QpRoutes(payload), {
                    ...config,
                    count: count + 1
                });
                expect(overflow.status).toBe('error');
                expect(qpKeys((await snapshot(controller, AF.IPV6_QP)).list)).toEqual(qpKeys(rows.list));
                expect(updates(controller, failureMark, 2, 241)).toEqual([]);
                expect(updates(controller, failureMark, 2, 241, true)).toEqual([]);
            }
        }
        const mark = controller.getClientUpdates().length;
        const result = await page.evaluate(() => window.bgpApi.withdrawRouteGroup({ groupId: 'ipv6-qp-range-wire' }));
        expect(result.status, result.msg).toBe('success');
        expect(result.data.deleted).toBe(count);
        const withdrawals = await withdrawn(controller, mark, 2, 241, count);
        expect(qpKeys(withdrawals.flatMap(update => update.mpUnreach.withdrawnRoutes))).toEqual(qpKeys(previousRoutes));
        expect((await snapshot(controller, AF.IPV6_QP)).total).toBe(0);
    });

    test('IPv6 MVPN advertises 128-bit source and group keys and withdraws the selected route', async ({ page }) => {
        const family = AF.IPV6_MVPN;
        await startPeer(page, controller, { family, clientFamily: 'ipv6-mvpn' });
        const sourceIp = '2001:db8:1::10';
        const groups = ['ff3e::ffff:ffff', 'ff3e::1:0:0'];
        const nextHop = '2001:db8:1::1';
        const config = groupConfig('ipv6-mvpn-wire', family, {
            count: 2,
            routeType: 5,
            rd: '65000:100',
            sourceIp,
            groupIp: groups[0],
            nlriRules: [{ type: 'mpNextHop', mode: 'fixed', value: nextHop }]
        });
        const addressHex = ip => Buffer.from(ipaddr.parse(ip).toByteArray()).toString('hex');
        const expected = groups.map(group => `0000fde80000006480${addressHex(sourceIp)}80${addressHex(group)}`);
        let mark = controller.getClientUpdates().length;
        await generate(page, 'generateIpv6MvpnRoutes', config);
        const packets = await announced(controller, mark, 2, 5, 2);
        expect(packets.every(({ mpReach }) => mpReach.nextHopLength === 16 && mpReach.nextHop === nextHop)).toBe(true);
        const routes = packets.flatMap(update => update.mpReach.nlri);
        expect(routes.map(route => route.routeType)).toEqual([5, 5]);
        expect(routes.map(route => route.rawNlri)).toEqual(expected);
        const rows = (await snapshot(controller, family, 5)).list;
        expect(rows.map(route => addressHex(route.groupIp)).sort()).toEqual(groups.map(addressHex).sort());
        const selected = rows.find(route => addressHex(route.groupIp) === addressHex(groups[0]));
        const detail = await page.evaluate(route => window.bgpApi.getRouteDetail(route.addressFamily, route), selected);
        expect(detail.status, detail.msg).toBe('success');
        expect(detail.data.rawNlri).toBe(expected[0]);

        mark = controller.getClientUpdates().length;
        const removed = await page.evaluate(
            route => window.bgpApi.deleteIpv6MvpnRoutes({ ...route, count: 1 }),
            selected
        );
        expect(removed.status, removed.msg).toBe('success');
        const single = await withdrawn(controller, mark, 2, 5, 1);
        expect(single[0].mpUnreach.withdrawnRoutes[0].rawNlri).toBe(expected[0]);
        expect((await snapshot(controller, family, 5)).total).toBe(1);
        mark = controller.getClientUpdates().length;
        const remaining = await page.evaluate(groupId => window.bgpApi.withdrawRouteGroup({ groupId }), config.groupId);
        expect(remaining.data.deleted).toBe(1);
        const last = await withdrawn(controller, mark, 2, 5, 1);
        expect(last[0].mpUnreach.withdrawnRoutes[0].rawNlri).toBe(expected[1]);
        expect((await snapshot(controller, family)).total).toBe(0);
    });

    test('MVPN preserves Leaf references and replaces only the RD of Type 6 source and group routes', async ({
        page
    }) => {
        await startPeer(page, controller, { family: AF.IPV4_MVPN, clientFamily: 'ipv4-mvpn' });
        const leafHex = '020c0000fde8000000640000fde8';
        const leaf = groupConfig('mvpn-leaf-wire', AF.IPV4_MVPN, {
            routeType: 4,
            leafRouteKey: leafHex,
            originatingRouterIp: '192.0.2.10',
            count: 2,
            nlriRules: [{ type: 'mpNextHop', mode: 'fixed', value: '192.0.2.200' }]
        });
        let mark = controller.getClientUpdates().length;
        await generate(page, 'generateIpv4MvpnRoutes', leaf);
        const leafPackets = await announced(controller, mark, 1, 5, 2);
        const leafNlri = leafPackets.flatMap(update => update.mpReach.nlri);
        expect(leafNlri.map(route => route.routeType)).toEqual([4, 4]);
        expect(leafNlri.map(route => route.rawNlri)).toEqual([`${leafHex}c000020a`, `${leafHex}c000020b`]);
        const leafRows = await snapshot(controller, AF.IPV4_MVPN, 4);
        expect(leafRows.list.map(route => route.leafRouteKey)).toEqual([leafHex, leafHex]);
        mark = controller.getClientUpdates().length;
        const joined = groupConfig('mvpn-join-wire', AF.IPV4_MVPN, {
            routeType: 6,
            rd: '065000:0100',
            sourceAs: 65001,
            sourceIp: '198.51.100.7',
            groupIp: '239.1.1.1',
            count: 2,
            nlriRules: []
        });
        await generate(page, 'generateIpv4MvpnRoutes', joined);
        const joinPackets = await announced(controller, mark, 1, 5, 2);
        expect(joinPackets.every(update => update.mpReach.nextHopLength === 0)).toBe(true);
        for (const [index, route] of joinPackets.flatMap(update => update.mpReach.nlri).entries()) {
            const bytes = Buffer.from(route.rawNlri, 'hex');
            expect(route.routeType).toBe(6);
            expect(bytes.readUInt32BE(8)).toBe(65001);
            expect(bytes[12]).toBe(32);
            expect([...bytes.subarray(13, 17)]).toEqual([198, 51, 100, 7]);
            expect(bytes[17]).toBe(32);
            expect([...bytes.subarray(18, 22)]).toEqual([239, 1, 1, 1 + index]);
        }
        const beforeCollision = (await snapshot(controller, AF.IPV4_MVPN)).total;
        const collision = await page.evaluate(config => window.bgpApi.generateIpv4MvpnRoutes(config), {
            ...joined,
            groupId: 'mvpn-other-owner'
        });
        expect(collision.status).toBe('error');
        expect(collision.msg).toContain('conflicts with route group');
        expect((await snapshot(controller, AF.IPV4_MVPN)).total).toBe(beforeCollision);
        mark = controller.getClientUpdates().length;
        await generate(page, 'generateIpv4MvpnRoutes', {
            ...joined,
            nlriPatterns: { rd: { mode: 'list', values: ['65000:101', '65000:102'] } }
        });
        const replaced = await announced(controller, mark, 1, 5, 2);
        const removed = await withdrawn(controller, mark, 1, 5, 2);
        const oldJoins = joinPackets.flatMap(update => update.mpReach.nlri).map(route => route.rawNlri);
        const removedJoins = removed.flatMap(update => update.mpUnreach.withdrawnRoutes).map(route => route.rawNlri);
        expect(removedJoins.sort()).toEqual([...oldJoins].sort());
        const newJoins = replaced.flatMap(update => update.mpReach.nlri).map(route => route.rawNlri);
        expect(newJoins).toEqual(
            oldJoins.map((raw, index) => {
                const nlri = Buffer.from(raw, 'hex');
                nlri.writeUInt32BE(101 + index, 4);
                return nlri.toString('hex');
            })
        );
        expect((await snapshot(controller, AF.IPV4_MVPN, 6)).list.map(route => route.rd)).toEqual([
            '65000:101',
            '65000:102'
        ]);
        mark = controller.getClientUpdates().length;
        const result = await page.evaluate(() => window.bgpApi.withdrawRouteGroup({ groupId: 'mvpn-leaf-wire' }));
        expect(result.data.deleted).toBe(2);
        const withdrawals = await withdrawn(controller, mark, 1, 5, 2);
        expect(withdrawals.flatMap(update => update.mpUnreach.withdrawnRoutes).map(route => route.rawNlri)).toEqual(
            leafNlri.map(route => route.rawNlri)
        );
        expect((await snapshot(controller, AF.IPV4_MVPN)).total).toBe(2);
    });
});
