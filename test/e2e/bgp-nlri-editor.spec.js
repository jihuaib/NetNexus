const { test, expect } = require('../../scripts/e2e-support/electron-test');
const { BgpE2eController, getBrowserMockScript } = require('../../scripts/e2e-support');

const families = [
    ['ipv4', 1, 'prefix'],
    ['ipv4-label', 12, 'label'],
    ['ipv6', 2, 'prefix'],
    ['vpnv4', 4, 'rd'],
    ['vpnv6', 5, 'rd'],
    ['evpn', 3, 'macAddress'],
    ['ipv4-mvpn', 6, 'rd'],
    ['ipv6-mvpn', 7, 'rd'],
    ['ipv4-qp', 8, 'dqpn'],
    ['ipv6-qp', 9, 'dqpn'],
    ['ipv6-sr-policy', 18, 'color'],
    ['ipv4-sr-policy', 19, 'color']
];

async function openNlri(page, profile) {
    await page.goto(`/#/bgp/route-${profile}`);
    const control = name => page.getByTestId(`bgp-${profile}-${name}`);
    const generate =
        profile === 'ipv4' ? page.getByTestId('bgp-generate-ipv4-routes-button') : control('generate-routes-button');
    await expect(generate).toBeEnabled();
    const group = await control('route-workspace').getAttribute('data-active-group-id');
    const node = control(`tree-nlri-${group}`);
    await node.click();
    return { control, group, node };
}
async function choose(page, locator, label) {
    await locator.click();
    await page.getByRole('option', { name: label, exact: true }).click();
}

test.describe('NLRI editor and preview', () => {
    test.describe.configure({ mode: 'parallel' });
    let controller;
    test.beforeEach(async ({ page }) => {
        controller = new BgpE2eController();
        await page.exposeFunction('__bgpE2eCall', (method, ...args) => controller.call(method, ...args));
        controller.onEvent(event =>
            page.evaluate(({ type, data }) => window.__bgpE2eEmit?.(type, data), event).catch(() => {})
        );
        await page.addInitScript({ content: getBrowserMockScript('bgp') });
        await page.goto('/#/bgp/bgp-config');
        await expect(page.getByTestId('bgp-config-page')).toBeVisible();
        controller.setBgpPort(await BgpE2eController.getFreePort());
    });
    test.afterEach(async () => {
        await controller?.cleanup();
    });

    for (const [profile, family, key] of families) {
        test(`${profile} has one editable NLRI leaf with a persistent preview`, async ({ page }) => {
            const started = await page.evaluate(
                addressFamily =>
                    window.bgpApi.startBgp({
                        localAs: '65000',
                        routerId: '192.0.2.1',
                        addressFamily: [addressFamily]
                    }),
                family
            );
            expect(started.status, started.msg).toBe('success');
            const { control, group, node } = await openNlri(page, profile);
            const preview = control('nlri-preview');
            const field = control(`route-${key}-mode`);
            const editor = control('node-editor-scroll');
            await expect(editor.getByRole('heading', { name: 'NLRI', exact: true })).toBeVisible();
            await expect(field).toBeVisible();
            await expect(node.locator('xpath=ancestor::*[@role="treeitem"][1]')).not.toHaveAttribute(
                'aria-expanded',
                'true'
            );
            await expect(control('route-tree').locator('[data-rule-section="nlri"]')).toHaveCount(0);
            await expect(preview.locator('tbody tr').first()).toBeVisible();
            await control(`tree-group-${group}`).click();
            await expect(editor.getByRole('heading', { name: '路由组', exact: true })).toBeVisible();
            await expect(control('route-group-name')).toBeVisible();
            await control(`tree-attributes-${group}`).click();
            await expect(field).toHaveCount(0);
            await expect(preview).toBeVisible();
            const toggle = control('toggle-nlri-preview');
            await toggle.click();
            await expect(toggle).toHaveAttribute('aria-expanded', 'false');
            await node.click();
            await expect(toggle).toHaveAttribute('aria-expanded', 'false');
            await toggle.click();
            await expect(preview.locator('table')).toBeVisible();
        });
    }

    const mvpnFields = [
        ['rd', 'originatingRouterIp'],
        ['rd', 'sourceAs'],
        ['rd', 'sourceIp', 'groupIp', 'originatingRouterIp'],
        ['leafRouteKey', 'originatingRouterIp'],
        ['rd', 'sourceIp', 'groupIp'],
        ['rd', 'sourceAs', 'sourceIp', 'groupIp'],
        ['rd', 'sourceAs', 'sourceIp', 'groupIp']
    ];
    for (const [profile, family, expectedFields] of [
        [
            'evpn',
            3,
            [
                ['esi', 'ethernetTagId', 'rd', 'label'],
                ['esi', 'ethernetTagId', 'macAddress', 'ipAddress', 'rd', 'label'],
                ['ethernetTagId', 'originatingRouterIp', 'rd'],
                ['esi', 'originatingRouterIp', 'rd'],
                ['esi', 'ethernetTagId', 'prefix', 'mask', 'gatewayIp', 'rd', 'label']
            ]
        ],
        ['ipv4-mvpn', 6, mvpnFields],
        ['ipv6-mvpn', 7, mvpnFields]
    ]) {
        test(`${profile} exposes the NLRI field rules of every route type`, async ({ page }) => {
            await page.evaluate(
                addressFamily =>
                    window.bgpApi.startBgp({ localAs: '65000', routerId: '192.0.2.1', addressFamily: [addressFamily] }),
                family
            );
            const { control } = await openNlri(page, profile);
            const type = control('route-routeType-select');
            for (const [index, expected] of expectedFields.entries()) {
                await type.click();
                await page.getByRole('option').nth(index).click();
                const rows = control('node-editor-scroll').locator('[data-nlri-field]');
                await expect
                    .poll(() => rows.evaluateAll(nodes => nodes.map(node => node.dataset.nlriField).sort()))
                    .toEqual([...expected].sort());
                await expect(control('nlri-preview').locator('tbody tr').first()).toBeVisible();
            }
        });
    }

    test('IPv6 MVPN shows route details and deletes only the selected family and type', async ({ page }) => {
        await page.setViewportSize({ width: 1920, height: 1080 });
        const started = await page.evaluate(() =>
            window.bgpApi.startBgp({ localAs: '65000', routerId: '192.0.2.1', addressFamily: [6, 7] })
        );
        expect(started.status, started.msg).toBe('success');
        const ipv4 = await openNlri(page, 'ipv4-mvpn');
        await ipv4.control('generate-routes-button').click();
        await controller.waitForRoutes(6, 1);
        const { control } = await openNlri(page, 'ipv6-mvpn');
        await control('generate-routes-button').click();
        await controller.waitForRoutes(7, 1);

        await control('add-group-button').click();
        const group = await control('route-workspace').getAttribute('data-active-group-id');
        await control(`tree-nlri-${group}`).click();
        await choose(page, control('route-routeType-select'), 'Type 3 · S-PMSI A-D');
        await control('route-sourceIp-input').fill('2001:db8:60::1');
        await control('route-groupIp-input').fill('ff3e::100');
        await control('route-count-input').fill('3');
        await control('generate-routes-button').click();
        const table = control('route-table-3');
        const details = table.getByRole('button', { name: '详情', exact: true });
        await expect(details).toHaveCount(3);
        await details.first().click();
        await expect(page.getByTestId('bgp-route-detail-prefix')).toContainText('2001:db8:60::1');
        await page.keyboard.press('Escape');
        await table.getByRole('button', { name: '删除', exact: true }).first().click();
        await expect(details).toHaveCount(2);
        await page.getByRole('button', { name: '删除当前类型全部' }).click();
        await page.getByRole('dialog', { name: '确认删除' }).getByRole('button', { name: '确定' }).click();
        await expect(details).toHaveCount(0);
        expect((await controller.waitForRoutes(7, 1)).list[0].routeType).toBe(1);
        expect((await controller.waitForRoutes(6, 1)).list[0].routeType).toBe(1);
    });

    test('previews and sends exactly Count IPv4 paths with independent prefix and Path ID counters', async ({
        page
    }) => {
        const peer = await page.evaluate(async () => {
            const result = await window.bgpApi.startBgp({
                localAs: '65000',
                routerId: '192.0.2.1',
                addressFamily: [1]
            });
            if (result.status !== 'success') return result;
            return window.bgpApi.configIpv4Peer({
                peerIp: '127.0.0.1',
                peerAs: '65000',
                holdTime: '90',
                openCap: [1, 2, 65, 69],
                addressFamily: [1],
                addressFamilyConfig: { 1: { sendAddPath: true } }
            });
        });
        expect(peer.status, peer.msg).toBe('success');
        await controller.startMockClient({
            localAs: 65000,
            addressFamilies: ['ipv4-unc'],
            addPathAddressFamilies: ['ipv4-unc']
        });
        await controller.waitForClientEvent('established');
        const { control, group } = await openNlri(page, 'ipv4');
        const field = (name, suffix) => control(`route-${name}-${suffix}`);
        await field('count', 'input').fill('6');
        await field('prefix', 'input').fill('198.51.100.1');
        await field('mask', 'input').fill('32');
        await field('prefix', 'advanced').click();
        await field('prefix', 'repeat').fill('2');
        await control('nlri-add-addPath').click();
        await choose(page, field('pathId', 'mode'), '递增');
        await field('pathId', 'start').fill('10');
        await field('pathId', 'advanced').click();
        await field('pathId', 'cycle').fill('2');
        const expected = [1, 2, 3].flatMap(last => [10, 11].map(id => `198.51.100.${last}/32#${id}`));
        const rows = control('nlri-preview').locator('tbody tr');
        const expectedPreview = expected.map(key => key.split(/[\/#]/));
        await expect
            .poll(() => rows.evaluateAll(items => items.map(row => [...row.cells].map(cell => cell.textContent))))
            .toEqual(expectedPreview);
        await page.getByTestId('bgp-generate-ipv4-routes-button').click();
        const identities = rows =>
            rows.map(route => `${route.prefix ?? route.ip}/${route.length ?? route.mask}#${route.pathId}`).sort();
        const snapshot = await controller.waitForRoutes(1, 6);
        expect(identities(snapshot.list)).toEqual(expected);
        const announcements = packets => packets.flatMap(packet => packet.nlri || []);
        const received = await controller.waitForClientUpdates(packets => announcements(packets).length >= 6);
        expect(identities(announcements(received))).toEqual(expected);
        await page.setViewportSize({ width: 1536, height: 960 });
        await field('pathId', 'advanced').click();
        await field('prefix', 'advanced').click();
        await page.locator('.nn-toast-close').evaluateAll(buttons => buttons.forEach(button => button.click()));
        await expect(page.locator('.nn-toast')).toHaveCount(0);
        await page.mouse.move(800, 100);
        await page.screenshot({ path: test.info().outputPath('bgp-route-ipv4-nlri.png'), fullPage: true });
        await control(`tree-group-${group}`).click({ button: 'right' });
        await control('withdraw-group-button').click();
        const withdrawn = packets => packets.flatMap(packet => packet.withdrawnRoutes || []);
        const withdrawnPackets = await controller.waitForClientUpdates(packets => withdrawn(packets).length >= 6);
        expect(identities(withdrawn(withdrawnPackets))).toEqual(expected);
    });

    test('keeps generated rows and columns until a replacement generation succeeds', async ({ page }) => {
        const owner = await page.evaluate(async () => {
            await window.bgpApi.startBgp({ localAs: '65000', routerId: '192.0.2.1', addressFamily: [1] });
            return window.bgpApi.generateIpv4Routes({
                groupId: 'snapshot-owner',
                groupName: 'Snapshot owner',
                addressFamily: 1,
                prefix: '198.51.100.150',
                mask: 32,
                count: 1,
                nlriRules: [],
                attributeRules: [{ type: 'originatorId', mode: 'fixed', value: '192.0.2.77' }]
            });
        });
        expect(owner.status, owner.msg).toBe('success');
        const { control, node } = await openNlri(page, 'ipv4');
        const field = (name, suffix = 'input') => control(`route-${name}-${suffix}`);
        const generate = page.getByTestId('bgp-generate-ipv4-routes-button');
        const table = control('route-table');
        const headers = table.locator('.nn-table-thead .nn-table-cell');
        const rows = table.locator('.nn-table-tbody > .nn-table-row');
        const preview = control('nlri-preview');
        await field('prefix').fill('198.51.100.1');
        await field('mask').fill('32');
        await field('count').fill('2');
        await control('nlri-add-addPath').click();
        await choose(page, field('pathId', 'mode'), '固定');
        await field('pathId', 'value').fill('0');
        const med = control('tree-attribute-med');
        await med.click();
        await control('attribute-value-input').fill('4242');
        await generate.click();
        await expect(table).toContainText('共 3 条，每页 25 条');
        const generatedHeaders = await headers.allTextContents();
        expect(generatedHeaders).toEqual(expect.arrayContaining(['Path ID', 'MED']));
        for (const host of [1, 2]) {
            const cells = rows.filter({ hasText: `198.51.100.${host}/32` }).locator('td');
            await expect(cells.nth(generatedHeaders.indexOf('Path ID'))).toHaveText('0');
            await expect(cells.nth(generatedHeaders.indexOf('MED'))).toHaveText('4242');
        }
        await expect(rows.filter({ hasText: '198.51.100.150/32' })).toContainText('192.0.2.77');
        const generatedRows = await rows.allTextContents();
        async function expectLastGeneration() {
            await expect(headers).toHaveText(generatedHeaders);
            await expect(rows).toHaveText(generatedRows);
            await expect(table).toContainText('共 3 条，每页 25 条');
        }
        await med.click({ button: 'right' });
        await control('remove-attribute-button').click();
        await node.click();
        await field('pathId', 'remove').click();
        await field('prefix').fill('198.51.100.150');
        await field('count').fill('3');
        await expect(preview.locator('tbody tr')).toHaveCount(3);
        await expect(preview).toContainText('198.51.100.152');
        await expect(preview).not.toContainText('Path ID');
        await expectLastGeneration();
        await expect(page.locator('.workspace-save-state')).toContainText('未保存');
        await control('save-workspace-button').click();
        await expect(page.locator('.workspace-save-state')).toContainText('已保存');
        const saved = await page.evaluate(() => window.bgpApi.loadIpv4UNCRouteConfig());
        expect(saved.data.routeWorkspace.groups[0].config).toMatchObject({ prefix: '198.51.100.150', count: '3' });
        await page.reload();
        await expect(field('prefix')).toHaveValue('198.51.100.150');
        await expect(field('pathId', 'mode')).toHaveCount(0);
        await expectLastGeneration();

        // The owner was generated outside this workspace, so the conflict is rejected by the route store.
        await generate.click();
        await expect(page.locator('.nn-toast-error')).toContainText('Snapshot owner');
        await page.locator('.nn-toast-error .nn-toast-close').click();
        await expectLastGeneration();
        await field('prefix').fill('198.51.100.201');
        await generate.click();
        await expect(table).toContainText('共 4 条，每页 25 条');
        await expect(headers.filter({ hasText: /^(Path ID|MED)$/ })).toHaveCount(0);
        await expect(rows).toHaveCount(4);
        for (const host of [201, 202, 203]) await expect(table).toContainText(`198.51.100.${host}/32`);
        await expect(table).not.toContainText('198.51.100.1/32');
        await expect(rows.filter({ hasText: '198.51.100.150/32' })).toContainText('192.0.2.77');
    });

    test('changing groups cancels an in-flight large preview and preflight', async ({ page }) => {
        await page.evaluate(() =>
            window.bgpApi.startBgp({ localAs: '65000', routerId: '192.0.2.1', addressFamily: [2] })
        );
        const { control, group } = await openNlri(page, 'ipv6');
        await control('add-group-button').click();
        const small = await control('route-workspace').getAttribute('data-active-group-id');
        expect(small).not.toBe(group);
        await control(`tree-nlri-${group}`).click();
        const field = (key, part = 'input') => control(`route-${key}-${part}`);
        await field('mask').fill('128');
        await choose(page, field('prefix', 'mode'), '随机');
        await field('prefix', 'min').fill('2001:db8::');
        await field('prefix', 'max').fill('2001:db8:ffff:ffff:ffff:ffff:ffff:ffff');
        // Observe the actual browser workers without replacing their computation or replies.
        await page.evaluate(() => {
            window.routeWorkers = [];
            const NativeWorker = window.Worker;
            window.Worker = class extends NativeWorker {
                postMessage(message, ...args) {
                    this.trace = { operation: message.operation, replied: false, terminated: false };
                    window.routeWorkers.push(this.trace);
                    this.addEventListener(
                        'message',
                        () => {
                            this.trace.replied = true;
                        },
                        { once: true }
                    );
                    return super.postMessage(message, ...args);
                }
                terminate() {
                    if (this.trace) this.trace.terminated = true;
                    return super.terminate();
                }
            };
        });
        await field('count').fill('2000000');
        await expect(control('nlri-preview')).toHaveAttribute('aria-busy', 'true');
        await control('generate-routes-button').click();
        await expect(control('generate-routes-button')).toContainText('正在校验');
        await control(`tree-nlri-${small}`).click();
        await expect(control('nlri-preview')).toHaveAttribute('aria-busy', 'false');
        await expect(control('nlri-preview').locator('tbody tr')).toHaveCount(6);
        await expect(control('generate-routes-button')).toBeEnabled();
        const canceled = await page.evaluate(() =>
            window.routeWorkers.filter(w => w.terminated && !w.replied).map(w => w.operation)
        );
        expect(canceled.sort()).toEqual(['preflight', 'preview']);
        const routes = await controller.invokeWorker('getRoutes', { addressFamily: 2, page: 1, pageSize: 5 });
        expect(routes.data.total).toBe(0);
    });

    test('a small group detects an overlap deep inside a large group in the background', async ({ page }) => {
        await page.evaluate(() =>
            window.bgpApi.startBgp({ localAs: '65000', routerId: '192.0.2.1', addressFamily: [1] })
        );
        const { control } = await openNlri(page, 'ipv4');
        const field = key => control(`route-${key}-input`);
        await field('prefix').fill('198.18.0.0');
        await field('mask').fill('32');
        await field('count').fill('65536');
        await expect(control('nlri-preview').locator('tbody tr')).toHaveCount(6);
        await control('add-group-button').click();
        const small = await control('route-workspace').getAttribute('data-active-group-id');
        await control(`tree-nlri-${small}`).click();
        await field('prefix').fill('198.18.254.254');
        await field('mask').fill('32');
        await field('count').fill('1');
        await expect(control('nlri-preview').locator('tbody tr')).toHaveCount(1);
        const worker = page.waitForEvent('worker');
        await page.getByTestId('bgp-generate-ipv4-routes-button').click();
        await worker;
        await expect(page.locator('.nn-toast-error')).toContainText('198.18.254.254/32 NLRI 路由键重叠');
        const routes = await controller.invokeWorker('getRoutes', { addressFamily: 1, page: 1, pageSize: 5 });
        expect(routes.data.total).toBe(0);
    });

    test('checks the full 65536-row IPv6 QP range in the background before generating', async ({ page }) => {
        await page.evaluate(() =>
            window.bgpApi.startBgp({ localAs: '65000', routerId: '192.0.2.1', addressFamily: [9] })
        );
        const { control } = await openNlri(page, 'ipv6-qp');
        const field = (key, part = 'input') => control(`route-${key}-${part}`);
        await choose(page, field('prefix', 'mode'), '区间递增');
        await field('prefix').fill('2001:db8::1');
        await field('count').fill('65536');
        await expect(control('nlri-preview')).toContainText('65535');
        await control('generate-routes-button').click();
        await expect(field('count')).toHaveAttribute('aria-invalid', 'true');
        await expect(control('generate-routes-button')).toBeEnabled();
        const routes = await controller.invokeWorker('getRoutes', { addressFamily: 9, page: 1, pageSize: 5 });
        expect(routes.data.total).toBe(0);
        await field('prefix').fill('2001:db8::');
        await expect(control('nlri-preview').locator('tbody tr')).toHaveCount(6);
        await expect(field('count')).not.toHaveAttribute('aria-invalid', 'true');
    });

    test('opens a saved ADD-PATH group and persists random Path IDs matching the preview', async ({ page }) => {
        await page.evaluate(async () => {
            await window.bgpApi.startBgp({ localAs: '65000', routerId: '192.0.2.1', addressFamily: [1] });
            const config = {
                addressFamily: 1,
                prefix: '203.0.113.1',
                mask: 32,
                count: '4',
                nlriRules: [{ id: 'legacy-path', type: 'addPath', count: 2 }]
            };
            const group = { id: 'saved-paths', name: 'Saved paths', config };
            await window.bgpApi.saveIpv4UNCRouteConfig({
                ...config,
                routeWorkspace: { version: 6, activeGroupId: group.id, groups: [group] }
            });
        });
        const { control } = await openNlri(page, 'ipv4');
        const field = (name, suffix) => control(`route-${name}-${suffix}`);
        await expect(field('pathId', 'mode')).toContainText('递增');
        await field('pathId', 'advanced').click();
        await expect(field('pathId', 'cycle')).toHaveValue('2');
        await choose(page, field('pathId', 'mode'), '随机');
        await field('pathId', 'min').fill('10');
        await field('pathId', 'max').fill('100000');
        await control('save-workspace-button').click();
        await expect(page.locator('.workspace-save-state')).toContainText('已保存');
        const saved = await page.evaluate(() => window.bgpApi.loadIpv4UNCRouteConfig());
        expect(saved.data.nlriSeed).toEqual(expect.any(Number));
        const rows = control('nlri-preview').locator('tbody tr');
        const ids = () =>
            rows.evaluateAll(items => items.map(row => Number(row.cells[row.cells.length - 1].textContent)));
        await expect(rows).toHaveCount(4);
        const previewIds = await ids();
        await page.reload();
        await expect(rows).toHaveCount(4);
        expect(await ids()).toEqual(previewIds);
        await page.getByTestId('bgp-generate-ipv4-routes-button').click();
        const snapshot = await controller.waitForRoutes(1, 4);
        expect(snapshot.list.map(route => route.pathId).sort((a, b) => a - b)).toEqual(
            previewIds.sort((a, b) => a - b)
        );
    });

    test('IPv6 QP restores a saved prefix range, edits DQPN in place and can return to fixed prefixes', async ({
        page
    }) => {
        await page.evaluate(() =>
            window.bgpApi.startBgp({ localAs: '65000', routerId: '192.0.2.1', addressFamily: [9] })
        );
        const { control } = await openNlri(page, 'ipv6-qp');
        const field = (name, suffix) => control(`route-${name}-${suffix}`);
        await choose(page, field('prefix', 'mode'), '区间递增');
        await field('prefix', 'input').fill('2001:db8::fffc');
        await field('count', 'input').fill('4');
        await expect(field('mask', 'input')).toBeDisabled();
        await expect(field('ipRangeStartBit', 'select')).toContainText('112');
        await choose(page, field('dqpn', 'mode'), '固定');
        await field('dqpn', 'value').fill('7');
        await expect(control('nlri-preview').locator('tbody tr').last()).toContainText('2001:db8::ffff');
        await control('save-workspace-button').click();
        await expect(page.locator('.workspace-save-state')).toContainText('已保存');
        await page.reload();
        await expect(field('prefix', 'mode')).toContainText('区间递增');
        await expect(field('dqpn', 'value')).toHaveValue('7');
        await choose(page, field('prefix', 'mode'), '固定');
        await expect(field('mask', 'input')).toBeEnabled();
        await choose(page, field('dqpn', 'mode'), '值列表');
        await field('dqpn', 'values').fill('7\n8\n9\n10');
        await expect(control('nlri-preview').locator('tbody tr')).toHaveCount(4);
        await field('dqpn', 'remove').click();
        await expect(field('dqpn', 'mode')).toHaveCount(0);
        await control('nlri-add-dqpn').click();
        await expect(field('dqpn', 'mode')).toBeVisible();
    });
});
