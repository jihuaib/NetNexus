const { test, expect } = require('../../scripts/e2e-support/electron-test');
const { setupFeaturePagesE2e } = require('../../scripts/e2e-support');
const registry = require('../../shared/bgpAttributes.json');
const { collectBgpGeneratedRoutes } = require('../../electron/utils/bgp/simulator/bgpRouteGenerator');
const {
    buildAttributeRuleContext,
    getGeneratedAttributeValues
} = require('../../electron/utils/bgp/simulator/bgpAttributeRules');

const profiles = [
    { key: 'ipv6', family: 2, configKey: 'Ipv6UNCRouteConfig' },
    { key: 'ipv4-qp', family: 8, configKey: 'Ipv4QpRouteConfig' },
    { key: 'ipv6-qp', family: 9, configKey: 'Ipv6QpRouteConfig' },
    { key: 'ipv4-mvpn', family: 6, configKey: 'Ipv4MvpnRouteConfig' },
    { key: 'ipv6-mvpn', family: 7, configKey: 'Ipv6MvpnRouteConfig' }
];
const prefixFor = profile => `bgp-${profile.key}`;
const generateButtonId = profile =>
    profile.key === 'ipv4' ? 'bgp-generate-ipv4-routes-button' : `${prefixFor(profile)}-generate-routes-button`;
const basicFieldId = (profile, key) => `${prefixFor(profile)}-route-${key}-input`;
const bridge = `(() => {
    const patch = api => Object.assign(api || {}, {
        loadIpv4UNCRouteConfig: () => window.__featureE2eCall('bgp.loadIpv4UNCRouteConfig'),
        saveIpv4UNCRouteConfig: config => window.__featureE2eCall('bgp.saveIpv4UNCRouteConfig', config),
        generateIpv4Routes: config => window.__featureE2eCall('bgp.generateRoutes', config),
        getRouteGroupStates: () => window.__featureE2eCall('bgp.getRouteGroupStates'),
        withdrawRouteGroup: config => window.__featureE2eCall('bgp.withdrawRouteGroup', config),
        getRoutes: (...args) => window.__featureE2eCall('bgp.getRoutes', ...args)
    });
    let current = patch(window.bgpApi);
    Object.defineProperty(window, 'bgpApi', { configurable: true, get: () => current, set: api => { current = patch(api); } });
})();`;

async function openPage(page, profile) {
    await page.goto(`/#/bgp/route-${profile.key}`);
    await expect(page.getByTestId(generateButtonId(profile))).toBeEnabled();
}
async function groupId(page, profile) {
    return page.getByTestId(`${prefixFor(profile)}-route-workspace`).getAttribute('data-active-group-id');
}
async function selectRoot(page, profile) {
    await page.getByTestId(`${prefixFor(profile)}-tree-group-${await groupId(page, profile)}`).click();
}
async function selectNlri(page, profile) {
    await page.getByTestId(`${prefixFor(profile)}-tree-nlri-${await groupId(page, profile)}`).click();
}
async function selectOption(page, testId, label) {
    await page.getByTestId(testId).click();
    await page.getByRole('option', { name: label, exact: true }).click();
}
async function mode(page, profile, label) {
    await selectOption(page, `${prefixFor(profile)}-attribute-mode-select`, label);
}
async function addNode(page, profile, type) {
    const prefix = prefixFor(profile);
    const definition = registry.attributes.find(item => item.type === type);
    const section = definition.editorSection || definition.section || 'attributes';
    await page.getByTestId(`${prefix}-tree-${section}-${await groupId(page, profile)}`).click({ button: 'right' });
    await expect(page.getByTestId(`${prefix}-${section === 'nlri' ? 'nlri' : 'attribute'}-context-menu`)).toBeVisible();
    await page.getByTestId(`${prefix}-add-attribute-button`).click();
    const add = page.getByTestId(`${prefix}-add-attribute-${type}`);
    await expect(add).toBeVisible();
    await add.click({ force: true });
}
async function removeNode(page, profile, type) {
    const prefix = prefixFor(profile);
    if (type === 'dqpn') {
        await selectNlri(page, profile);
        await page.getByTestId(`${prefix}-route-dqpn-remove`).click();
        return;
    }
    await page.getByTestId(`${prefix}-tree-attribute-${type}`).first().click({ button: 'right' });
    await page.getByTestId(`${prefix}-remove-attribute-button`).click();
}
async function dismissToasts(page) {
    const buttons = page.locator('.nn-toast:not(.nn-toast-leaving) .nn-toast-close');
    await buttons.evaluateAll(nodes => nodes.forEach(node => node.click()));
    await expect(page.locator('.nn-toast')).toHaveCount(0);
}
async function generate(page, profile) {
    await dismissToasts(page);
    await page.getByTestId(generateButtonId(profile)).click();
}
async function groupMenu(page, profile) {
    const prefix = prefixFor(profile);
    await page.getByTestId(`${prefix}-tree-group-${await groupId(page, profile)}`).click({ button: 'right' });
    await expect(page.getByTestId(`${prefix}-group-context-menu`)).toBeVisible();
}
async function expectGeneratedCount(page, profile, count) {
    await expect(page.getByTestId(generateButtonId(profile))).toBeEnabled();
    await groupMenu(page, profile);
    await expect(
        page.getByTestId(`${prefixFor(profile)}-group-context-menu`).locator('.nn-context-menu-meta')
    ).toHaveText(`已生成 ${count} 条`);
    await page.keyboard.press('Escape');
    await selectNlri(page, profile);
}
async function groupAction(page, profile, action) {
    const prefix = prefixFor(profile);
    await groupMenu(page, profile);
    await page.getByTestId(`${prefix}-${action}-group-button`).click();
}

test.describe('BGP family tree workspaces', () => {
    let harness;
    let payloads;
    let generated;
    test.beforeEach(async ({ page }) => {
        harness = await setupFeaturePagesE2e(page);
        payloads = [];
        generated = new Map();
        const controller = harness.controller;
        const originalCall = controller.call.bind(controller);
        controller.call = async (method, ...args) => {
            if (method === 'bgp.getRouteGroupStates')
                return { status: 'success', data: { groups: [...generated.values()] } };
            if (method === 'bgp.withdrawRouteGroup') {
                const state = generated.get(args[0].groupId);
                generated.delete(args[0].groupId);
                for (const [family, rows] of controller.state.bgp.routes)
                    controller.state.bgp.routes.set(
                        family,
                        rows.filter(row => row.groupId !== args[0].groupId)
                    );
                return { status: 'success', data: { deleted: state?.routeCount || 0 } };
            }
            if (method === 'bgp.generateRoutes') {
                const config = JSON.parse(JSON.stringify(args[0]));
                payloads.push(config);
                const records = collectBgpGeneratedRoutes(config);
                const routeCount = records.length;
                generated.set(config.groupId, {
                    groupId: config.groupId,
                    groupName: config.groupName,
                    addressFamily: config.addressFamily,
                    routeCount,
                    generatedAt: Date.now()
                });
                const rows = (controller.state.bgp.routes.get(config.addressFamily) || []).filter(
                    row => row.groupId !== config.groupId
                );
                rows.push(
                    ...records.map((row, index) => ({
                        ...row,
                        groupId: config.groupId,
                        routeKey: `${config.groupId}:${index}`
                    }))
                );
                controller.state.bgp.routes.set(config.addressFamily, rows);
                return { status: 'success', msg: '路由生成成功' };
            }
            if (method === 'bgp.getRoutes') {
                const rows = (controller.state.bgp.routes.get(Number(args[0])) || []).filter(
                    row => !args[3]?.routeType || Number(row.routeType) === Number(args[3].routeType)
                );
                return { status: 'success', data: { list: rows, total: rows.length } };
            }
            return originalCall(method, ...args);
        };
        await page.addInitScript({ content: bridge });
    });
    test.afterEach(async () => {
        if (harness) await harness.cleanup();
    });

    test('configures route reflection and aggregation attributes from the route tree', async ({ page }) => {
        const profile = { key: 'ipv4', family: 1, configKey: 'Ipv4UNCRouteConfig' };
        const field = key => page.getByTestId(`bgp-ipv4-attribute-${key}-input`);
        await openPage(page, profile);
        await addNode(page, profile, 'originatorId');
        await field('value').fill('192.0.2.50');
        await addNode(page, profile, 'clusterList');
        await field('value').fill('192.0.2.20 192.0.2.10');
        await addNode(page, profile, 'atomicAggregate');
        await addNode(page, profile, 'aggregator');
        await field('as').fill('4200000001');
        await field('ip').fill('198.51.100.7');
        await generate(page, profile);
        await expect.poll(() => payloads.length).toBe(1);
        const { attr } = getGeneratedAttributeValues(buildAttributeRuleContext(payloads[0]), 0);
        expect(attr.pathAttributes.slice(-4)).toMatchObject([
            { type: 'originatorId', value: '192.0.2.50' },
            { type: 'clusterList', value: ['192.0.2.20', '192.0.2.10'] },
            { type: 'atomicAggregate', value: true },
            { type: 'aggregator', value: { as: 4200000001, ip: '198.51.100.7' } }
        ]);
    });

    for (const definition of [
        {
            type: 'communities',
            label: 'Community',
            formats: '标准团体输入格式',
            fixed: '65000:100\n65000:200',
            groups: ['65000:100 65000:200', '65000:300 65000:400'],
            incrementPrefix: '65123:',
            randomPrefix: '65001:'
        },
        {
            type: 'extendedCommunities',
            label: 'Extended Community',
            formats: '扩展团体输入格式',
            fixed: 'rt:65000:100\nsoo:65000:200\nhex:0002fde800000064',
            groups: ['rt:65000:100 soo:65000:200', 'hex:430a010203040506 soo:192.0.2.1:20'],
            incrementPrefix: 'soo:65000:',
            randomPrefix: 'color:1:'
        }
    ]) {
        test(`${definition.label} edits multiple values per route and preserves independent repeated nodes`, async ({
            page
        }) => {
            const profile = { key: 'ipv4', family: 1, configKey: 'Ipv4UNCRouteConfig' };
            const prefix = prefixFor(profile);
            await openPage(page, profile);
            await page.getByTestId(basicFieldId(profile, 'prefix')).fill('10.71.0.1');
            await page.getByTestId(basicFieldId(profile, 'mask')).fill('32');
            await page.getByTestId(basicFieldId(profile, 'count')).fill('3');
            await page.getByTestId(`${prefix}-tree-attribute-${definition.type}`).click();
            await expect(page.getByRole('table', { name: definition.formats })).toBeVisible();
            const valueInput = page.getByTestId(`${prefix}-attribute-value-input`);
            await expect(valueInput).toHaveJSProperty('tagName', 'TEXTAREA');
            await valueInput.fill(definition.fixed);
            const previews = page.getByTestId(`${prefix}-attribute-preview`).locator('code');
            await expect(previews).toHaveText(Array(3).fill(definition.fixed.replace(/\n/g, ' ')));
            await expect(page.getByTestId(`${prefix}-attribute-valueCount-input`)).toHaveCount(0);
            await generate(page, profile);
            await expect
                .poll(() => payloads.at(-1)?.attributeRules.find(rule => rule.type === definition.type)?.value)
                .toBe(definition.fixed);

            await mode(page, profile, '值列表');
            if (definition.type === 'communities') {
                const list = page.getByTestId(`${prefix}-attribute-values-input`);
                await list.fill('65000:1\n65000:2');
                await page.getByTestId(`${prefix}-attribute-community-select`).click();
                await page.getByRole('option', { name: 'BLACKHOLE · 65535:666', exact: true }).click();
                await expect(list).toHaveValue('65000:1\n65000:2 BLACKHOLE');
                await expect(previews).toHaveText(['65000:1', '65000:2 65535:666', '65000:1']);
            }
            await page.getByTestId(`${prefix}-attribute-values-input`).fill(definition.groups.join('\n'));
            await expect(previews).toHaveText([definition.groups[0], definition.groups[1], definition.groups[0]]);
            await expect(page.getByTestId(`${prefix}-attribute-valueCount-input`)).toHaveCount(0);
            await generate(page, profile);
            expect(payloads.at(-1).attributeRules.find(rule => rule.type === definition.type).values).toEqual(
                definition.groups
            );

            await mode(page, profile, '递增');
            await expect(page.getByTestId(`${prefix}-attribute-valueCount-input`)).toHaveValue('1');
            await page.getByTestId(`${prefix}-attribute-valueCount-input`).fill('2');
            const bound = key => page.getByTestId(`${prefix}-attribute-${key}Entry-input`);
            const start = `${definition.incrementPrefix}100`;
            await expect(page.getByTestId(`${prefix}-attribute-base-input`)).toHaveCount(0);
            await bound('start').fill(start);
            await page.getByTestId(`${prefix}-attribute-step-input`).fill('10');
            const incrementPreviews = ['100 110', '120 130', '140 150'].map(group =>
                group
                    .split(' ')
                    .map(value => `${definition.incrementPrefix}${value}`)
                    .join(' ')
            );
            await expect(previews).toHaveText(incrementPreviews);
            await addNode(page, profile, definition.type);
            await mode(page, profile, '随机');
            await expect(page.getByTestId(`${prefix}-attribute-valueCount-input`)).toHaveValue('1');
            await page.getByTestId(`${prefix}-attribute-valueCount-input`).fill('3');
            await expect(page.getByTestId(`${prefix}-attribute-base-input`)).toHaveCount(0);
            const min = `${definition.randomPrefix}400`;
            const max = `${definition.randomPrefix}402`;
            await bound('min').fill(min);
            await bound('max').fill(max);
            const randomGroups = await previews.allTextContents();
            for (const group of randomGroups) {
                const values = group.trim().split(/\s+/);
                expect(values).toHaveLength(3);
                for (const value of values) {
                    expect(value.startsWith(definition.randomPrefix)).toBe(true);
                    const suffix = Number(value.split(':').at(-1));
                    expect(suffix).toBeGreaterThanOrEqual(400);
                    expect(suffix).toBeLessThanOrEqual(402);
                }
            }
            await page.getByTestId(`${prefix}-save-workspace-button`).click();
            await expect(page.locator('.workspace-save-state')).toContainText('已保存');
            const savedRules = harness.controller.state.bgp.configs
                .get(profile.configKey)
                .attributeRules.filter(rule => rule.type === definition.type);
            expect(savedRules.map(rule => [rule.mode, rule.valueCount])).toEqual([
                ['increment', '2'],
                ['random', '3']
            ]);
            expect(savedRules[0].startEntry).toBe(start);
            expect(savedRules[1]).toMatchObject({ minEntry: min, maxEntry: max });
            await page.reload();
            await expect(page.getByTestId(generateButtonId(profile))).toBeEnabled();
            const nodes = page.getByTestId(`${prefix}-tree-attribute-${definition.type}`);
            await expect(nodes).toHaveCount(2);
            await nodes.first().click();
            await expect(page.getByTestId(`${prefix}-attribute-valueCount-input`)).toHaveValue('2');
            await expect(bound('start')).toHaveValue(start);
            await expect(previews).toHaveText(incrementPreviews);
            await nodes.last().click();
            await expect(page.getByTestId(`${prefix}-attribute-valueCount-input`)).toHaveValue('3');
            await expect(bound('min')).toHaveValue(min);
            await expect(bound('max')).toHaveValue(max);
            await generate(page, profile);
            await expectGeneratedCount(page, profile, 3);
            expect(
                payloads
                    .at(-1)
                    .attributeRules.filter(rule => rule.type === definition.type)
                    .map(rule => [rule.mode, rule.valueCount])
            ).toEqual([
                ['increment', '2'],
                ['random', '3']
            ]);
        });
    }

    for (const profile of [
        {
            key: 'ipv4',
            label: 'IPv4 UNC',
            family: 1,
            configKey: 'Ipv4UNCRouteConfig',
            prefix: '10.20.0.1',
            mask: '24',
            first: '10.20.0.0/24',
            last: '10.20.4.0/24'
        },
        {
            key: 'ipv4-label',
            label: 'IPv4 Label',
            family: 12,
            configKey: 'Ipv4LabelRouteConfig',
            prefix: '198.51.100.1',
            mask: '24',
            first: '198.51.100.0/24',
            last: '198.51.104.0/24'
        },
        {
            ...profiles[0],
            label: 'IPv6 UNC',
            prefix: '2001:db8:600::1',
            mask: '64',
            first: '2001:db8:600::/64',
            last: '2001:db8:600:4::/64'
        }
    ]) {
        test(`${profile.label} previews subnet strides and restores independent Path ID rules`, async ({ page }) => {
            const prefix = prefixFor(profile);
            await openPage(page, profile);
            await selectNlri(page, profile);
            await expect(page.getByRole('treeitem', { name: '生成设置' })).toHaveCount(0);
            await page.getByTestId(basicFieldId(profile, 'prefix')).fill(profile.prefix);
            await page.getByTestId(basicFieldId(profile, 'mask')).fill(profile.mask);
            await page.getByTestId(basicFieldId(profile, 'count')).fill('3');
            await expect(page.getByTestId(`${prefix}-route-prefix-step`)).toHaveValue('1');
            await page.getByTestId(`${prefix}-route-prefix-step`).fill('2');
            const preview = page.getByTestId(`${prefix}-nlri-preview`);
            await expect(preview).toContainText(profile.first.split('/')[0]);
            await expect(preview).toContainText(profile.last.split('/')[0]);
            await addNode(page, profile, 'addPath');
            await page.getByTestId(`${prefix}-route-pathId-advanced`).click();
            await page.getByTestId(`${prefix}-route-pathId-cycle`).fill('2');
            await expect(preview).toContainText('共 3 条');
            await page.getByTestId(`${prefix}-save-workspace-button`).click();
            await expect(page.locator('.workspace-save-state')).toContainText('已保存');
            const saved = harness.controller.state.bgp.configs.get(profile.configKey);
            expect(saved.nlriPatterns.prefix.step).toBe('2');
            expect(saved.addressFamily).toBe(profile.family);
            await page.reload();
            await expect(page.getByTestId(generateButtonId(profile))).toBeEnabled();
            await expect(page.getByTestId(`${prefix}-route-prefix-step`)).toHaveValue('2');
            await expect(preview).toContainText(profile.first.split('/')[0]);
            await expect(preview).toContainText(profile.last.split('/')[0]);
            await expect(preview).toContainText('共 3 条');
            await generate(page, profile);
            await expectGeneratedCount(page, profile, 3);
            expect(payloads.at(-1)).toMatchObject({
                addressFamily: profile.family,
                nlriPatterns: { prefix: { step: '2' } },
                count: '3'
            });
            expect(payloads.at(-1).nlriRules.find(rule => rule.type === 'addPath').cycle).toBe('2');

            if (profile.family === 1) {
                await groupAction(page, profile, 'copy');
                await selectNlri(page, profile);
                await page.getByTestId(basicFieldId(profile, 'prefix')).fill('10.20.1.0');
                await generate(page, profile);
                await expectGeneratedCount(page, profile, 3);
                expect(payloads).toHaveLength(2);
                expect(generated.size).toBe(2);
                await selectNlri(page, profile);
                await page.getByTestId(basicFieldId(profile, 'prefix')).fill('10.20.2.0');
                await generate(page, profile);
                await expect(page.locator('.nn-toast-error')).toContainText('重叠');
                expect(payloads).toHaveLength(2);
            }
        });
    }

    for (const profile of profiles) {
        test(`${profile.key} preserves independent repeated attributes and generated group ownership`, async ({
            page
        }) => {
            const prefix = prefixFor(profile);
            await openPage(page, profile);
            await expect(page.locator('.advanced-config-button')).toHaveCount(0);
            await selectRoot(page, profile);
            await page.getByTestId(`${prefix}-route-group-name`).fill(`Tree ${profile.key}`);
            await selectNlri(page, profile);
            await page.getByTestId(`${prefix}-route-count-input`).fill('2');
            await page.getByTestId(`${prefix}-tree-attribute-med`).click();
            await mode(page, profile, '递增');
            await page.getByTestId(`${prefix}-attribute-start-input`).fill('10');
            await page.getByTestId(`${prefix}-attribute-step-input`).fill('2');
            await addNode(page, profile, 'med');
            await mode(page, profile, '值列表');
            await page.getByTestId(`${prefix}-attribute-values-input`).fill('100\n200');
            await removeNode(page, profile, 'origin');
            await page.getByTestId(`${prefix}-save-workspace-button`).click();
            await expect(page.locator('.workspace-save-state')).toContainText('已保存');
            const saved = harness.controller.state.bgp.configs.get(profile.configKey);
            expect(saved.routeWorkspace.profile).toBe(profile.key);
            expect(saved.routeWorkspace.version).toBe(1);
            expect(saved.attributeRules.filter(rule => rule.type === 'med')).toHaveLength(2);
            await page.reload();
            await expect(page.getByTestId(`${prefix}-generate-routes-button`)).toBeEnabled();
            await expect(page.getByTestId(`${prefix}-tree-attribute-origin`)).toHaveCount(0);
            const medNodes = page.getByTestId(`${prefix}-tree-attribute-med`);
            await expect(medNodes).toHaveCount(2);
            await medNodes.first().click();
            await expect(page.getByTestId(`${prefix}-attribute-start-input`)).toHaveValue('10');
            await medNodes.last().click();
            await expect(page.getByTestId(`${prefix}-attribute-values-input`)).toHaveValue('100\n200');
            await expect(page.getByTestId(`${prefix}-attribute-enabled-switch`)).toHaveCount(0);
            await generate(page, profile);
            await expectGeneratedCount(page, profile, 2);
            expect(payloads.at(-1).groupName).toBe(`Tree ${profile.key}`);
            expect(
                payloads
                    .at(-1)
                    .attributeRules.filter(rule => rule.type === 'med')
                    .map(rule => rule.mode)
            ).toEqual(['increment', 'list']);
            expect(payloads.at(-1).attributeRules.some(rule => rule.type === 'origin')).toBe(false);
            expect(payloads.at(-1).attributeRules.some(rule => Object.hasOwn(rule, 'enabled'))).toBe(false);
            await groupAction(page, profile, 'withdraw');
            await expect(page.getByTestId(generateButtonId(profile))).toHaveText('生成本组路由');
            expect(generated.size).toBe(0);
            await groupMenu(page, profile);
            await expect(page.getByTestId(`${prefix}-withdraw-group-button`)).toHaveAttribute('aria-disabled', 'true');
            await page.keyboard.press('Escape');
            await expect(medNodes).toHaveCount(2);
        });
    }

    for (const profile of profiles.filter(item => item.key.includes('qp'))) {
        test(`${profile.key} edits IP and DQPN growth independently and edits the MP next hop BSID under Path Attributes`, async ({
            page
        }) => {
            const prefix = prefixFor(profile);
            await openPage(page, profile);
            await selectNlri(page, profile);
            await expect(page.getByTestId(`${prefix}-route-routeGrowthMode-select`)).toHaveCount(0);
            const ipMode = page.getByTestId(`${prefix}-route-prefix-mode`);
            const ipStep = page.getByTestId(`${prefix}-route-prefix-step`);
            await expect(ipMode).toContainText('递增');
            await page.getByTestId(`${prefix}-route-count-input`).fill('3');
            await ipStep.fill('2');
            const bsid = page.getByTestId(`${prefix}-tree-attribute-bsid`);
            await expect(bsid).toHaveAttribute('data-rule-section', 'attributes');
            await removeNode(page, profile, 'bsid');
            await addNode(page, profile, 'bsid');
            await expect(bsid.locator('.tree-node-name')).toHaveText('MP Next Hop（BSID）');
            await bsid.click();
            await mode(page, profile, '递增');
            await page.getByTestId(`${prefix}-attribute-start-input`).fill('2001:db8::a');
            await page.getByTestId(`${prefix}-attribute-step-input`).fill('1');
            await expect(page.locator('.node-editor-breadcrumb strong')).toHaveText(
                'Path Attributes / MP Next Hop（BSID）'
            );

            await selectNlri(page, profile);
            await expect(page.getByTestId(`${prefix}-tree-attribute-dqpn`)).toHaveCount(0);
            await selectOption(page, `${prefix}-route-dqpn-mode`, '固定');
            await page.getByTestId(`${prefix}-route-dqpn-value`).fill('42');
            await expect(page.getByTestId(`${prefix}-nlri-preview`).locator('tbody tr td:last-child')).toHaveText([
                '42',
                '42',
                '42'
            ]);
            await generate(page, profile);
            await expect.poll(() => payloads.at(-1)?.nlriRules.find(rule => rule.type === 'dqpn')?.value).toBe('42');
            expect(payloads.at(-1).ipStep).toBe('2');
            expect(Object.hasOwn(payloads.at(-1), 'routeGrowthMode')).toBe(false);
            expect(Object.hasOwn(payloads.at(-1), 'ipGenerationMode')).toBe(false);

            await selectNlri(page, profile);
            await selectOption(page, `${prefix}-route-prefix-mode`, '固定');
            await expect(ipStep).toHaveCount(0);
            await selectNlri(page, profile);
            await selectOption(page, `${prefix}-route-dqpn-mode`, '递增');
            await page.getByTestId(`${prefix}-route-dqpn-start`).fill('100');
            await page.getByTestId(`${prefix}-route-dqpn-step`).fill('3');
            await expect(page.getByTestId(`${prefix}-nlri-preview`).locator('tbody tr td:last-child')).toHaveText([
                '100',
                '103',
                '106'
            ]);
            await page.getByTestId(`${prefix}-save-workspace-button`).click();
            await expect(page.locator('.workspace-save-state')).toContainText('已保存');
            const saved = harness.controller.state.bgp.configs.get(profile.configKey);
            expect(saved.ipStep).toBe('0');
            expect(Object.hasOwn(saved, 'routeGrowthMode')).toBe(false);
            expect(Object.hasOwn(saved, 'ipGenerationMode')).toBe(false);
            await page.reload();
            await expect(page.getByTestId(`${prefix}-generate-routes-button`)).toBeEnabled();
            await expect(ipMode).toContainText('固定');
            await expect(ipStep).toHaveCount(0);
            await expect(page.getByTestId(`${prefix}-route-routeGrowthMode-select`)).toHaveCount(0);
            await page.screenshot({ path: test.info().outputPath('qp-fixed-ip.png'), fullPage: true });
            await selectNlri(page, profile);
            await expect(page.getByTestId(`${prefix}-route-dqpn-start`)).toHaveValue('100');
            await expect(page.getByTestId(`${prefix}-route-dqpn-step`)).toHaveValue('3');
            await expect(page.getByTestId(`${prefix}-nlri-preview`).locator('tbody tr td:last-child')).toHaveText([
                '100',
                '103',
                '106'
            ]);
            await generate(page, profile);
            await expect.poll(() => payloads.at(-1)?.ipStep).toBe('0');
            expect(Object.hasOwn(payloads.at(-1), 'routeGrowthMode')).toBe(false);
            expect(payloads.at(-1).nlriRules.find(rule => rule.type === 'dqpn')).toMatchObject({
                mode: 'increment',
                start: '100',
                step: '3'
            });

            await selectNlri(page, profile);
            await selectOption(page, `${prefix}-route-prefix-mode`, '递增');
            await expect(ipStep).toBeEnabled();
            await ipStep.fill('2');
            await generate(page, profile);
            await expect.poll(() => payloads.at(-1)?.ipStep).toBe('2');
            expect(payloads.at(-1).nlriRules.map(rule => rule.type)).toEqual(['dqpn', 'bsid']);
            expect(payloads.at(-1).attributeRules.some(rule => ['dqpn', 'bsid'].includes(rule.type))).toBe(false);
            expect(Object.hasOwn(payloads.at(-1), 'routeGrowthMode')).toBe(false);

            await removeNode(page, profile, 'dqpn');
            await generate(page, profile);
            await expect.poll(() => payloads.at(-1)?.nlriRules.some(rule => rule.type === 'dqpn')).toBe(false);
            expect(payloads.at(-1).ipStep).toBe('2');
            expect(Object.hasOwn(payloads.at(-1), 'routeGrowthMode')).toBe(false);
        });
    }

    test('IPv6 QP increments only selected low bits, keeps DQPN fixed and validates range capacity', async ({
        page
    }) => {
        test.setTimeout(60000);
        const profile = profiles.find(item => item.key === 'ipv6-qp');
        const prefix = prefixFor(profile);
        await openPage(page, profile);
        await page.getByTestId(`${prefix}-route-prefix-input`).fill('2001:db8::1234:0');
        await page.getByTestId(`${prefix}-route-mask-input`).fill('64');
        const count = page.getByTestId(`${prefix}-route-count-input`);
        await count.fill('3');
        await selectNlri(page, profile);
        await selectOption(page, `${prefix}-route-dqpn-mode`, '固定');
        await page.getByTestId(`${prefix}-route-dqpn-value`).fill('1');
        await selectNlri(page, profile);
        await page.getByTestId(`${prefix}-route-prefix-mode`).click();
        await expect(page.getByRole('option', { name: '随机 IP', exact: true })).toHaveCount(0);
        await page.getByRole('option', { name: '区间递增', exact: true }).click();
        const mask = page.getByTestId(`${prefix}-route-mask-input`);
        const rangeStart = page.getByTestId(`${prefix}-route-ipRangeStartBit-select`);
        const ipStep = page.getByTestId(`${prefix}-route-prefix-step`);
        const preview = page.getByTestId(`${prefix}-nlri-preview`);
        await expect(mask).toHaveValue('128');
        await expect(mask).toBeDisabled();
        await expect(rangeStart).toContainText('bit 112');
        await expect(ipStep).toBeEnabled();
        await expect(ipStep).toHaveValue('1');
        await expect(page.getByTestId(`${prefix}-route-ipRandomStartBit-select`)).toHaveCount(0);

        for (const startBit of [64, 80, 92, 96, 112]) {
            await rangeStart.click();
            await page.getByRole('option', { name: new RegExp(`^bit ${startBit}[^0-9]`) }).click();
            await expect(rangeStart).toContainText(`bit ${startBit}`);
            await expect(preview).toContainText('2001:db8::1234:0');
            await expect(preview).toContainText('2001:db8::1234:2');
            await generate(page, profile);
            await expectGeneratedCount(page, profile, 3);
            expect(payloads.at(-1)).toMatchObject({
                addressFamily: 9,
                prefix: '2001:db8::1234:0',
                mask: '128',
                count: '3',
                ipStep: '1',
                ipGenerationMode: 'rangeIncrement',
                ipRangeStartBit: String(startBit)
            });
            expect(payloads.at(-1).nlriRules.find(rule => rule.type === 'dqpn')).toMatchObject({
                mode: 'fixed',
                value: '1'
            });
        }
        await ipStep.fill('2');
        await expect(preview).toContainText('2001:db8::1234:4');
        await generate(page, profile);
        await expect.poll(() => payloads.at(-1)?.nlriPatterns?.prefix?.step).toBe('2');
        await expectGeneratedCount(page, profile, 3);
        const tableRows = page.getByTestId(`${prefix}-route-table`).locator('tbody tr');
        await expect(tableRows).toHaveCount(3);
        for (const [index, tail] of ['0', '2', '4'].entries()) {
            await expect(tableRows.nth(index).locator('td').nth(0)).toHaveText(`2001:db8::1234:${tail}/128 · DQPN 1/8`);
            await expect(tableRows.nth(index).locator('td').nth(1)).toHaveText('1');
        }
        await page.getByTestId(`${prefix}-save-workspace-button`).click();
        await expect(page.locator('.workspace-save-state')).toContainText('已保存');
        const saved = harness.controller.state.bgp.configs.get(profile.configKey);
        expect(saved).toMatchObject({
            ipGenerationMode: 'rangeIncrement',
            ipRangeStartBit: '112',
            ipStep: '2',
            mask: '128'
        });
        expect(saved.nlriRules.find(rule => rule.type === 'dqpn')).toMatchObject({ mode: 'fixed', value: '1' });
        await page.reload();
        await expect(page.getByTestId(generateButtonId(profile))).toBeEnabled();
        await expect(page.getByTestId(`${prefix}-route-prefix-mode`)).toContainText('区间递增');
        await expect(rangeStart).toContainText('bit 112');
        await expect(mask).toHaveValue('128');
        await expect(mask).toBeDisabled();
        await expect(ipStep).toHaveValue('2');
        await expect(ipStep).toBeEnabled();
        await expect(rangeStart).toContainText('bit 112');
        await expect(preview).toContainText('2001:db8::1234:4');
        await generate(page, profile);
        await expectGeneratedCount(page, profile, 3);
        await expect(tableRows.nth(1).locator('td').nth(0)).toHaveText('2001:db8::1234:2/128 · DQPN 1/8');
        await expect(tableRows.nth(1).locator('td').nth(1)).toHaveText('1');
        await page.screenshot({ path: test.info().outputPath('qp-ipv6-range-increment.png'), fullPage: true });
        await selectNlri(page, profile);
        await expect(page.getByTestId(`${prefix}-route-dqpn-mode`)).toContainText('固定');
        await expect(page.getByTestId(`${prefix}-route-dqpn-value`)).toHaveValue('1');
        await selectNlri(page, profile);

        const generatedPayloadCount = payloads.length;
        await ipStep.fill('1');
        await count.fill('65537');
        await generate(page, profile);
        await expect(count).toHaveAttribute('aria-invalid', 'true');
        await expect(page.locator('.nn-toast-error')).toBeVisible();
        expect(payloads).toHaveLength(generatedPayloadCount);
        await page.screenshot({ path: test.info().outputPath('qp-ipv6-range-capacity-error.png'), fullPage: true });
        await count.fill('3');
        await page.getByTestId(`${prefix}-route-prefix-input`).fill('2001:db8::1234:fffe');
        await generate(page, profile);
        await expect(count).toHaveAttribute('aria-invalid', 'true');
        expect(payloads).toHaveLength(generatedPayloadCount);
        await count.fill('2');
        await generate(page, profile);
        await expectGeneratedCount(page, profile, 2);
        await expect(preview).toContainText('2001:db8::1234:fffe');
        await expect(preview).toContainText('2001:db8::1234:ffff');

        await selectNlri(page, profile);
        await count.fill('1');
        for (const label of ['固定', '递增']) {
            await selectOption(page, `${prefix}-route-prefix-mode`, label);
            await expect(rangeStart).toHaveCount(0);
            await expect(mask).toBeEnabled();
            await expect(ipStep).toHaveCount(label === '固定' ? 0 : 1);
            await generate(page, profile);
            await expectGeneratedCount(page, profile, 1);
            expect(Object.hasOwn(payloads.at(-1), 'ipGenerationMode')).toBe(false);
            expect(Object.hasOwn(payloads.at(-1), 'ipRangeStartBit')).toBe(false);
            expect(payloads.at(-1).nlriRules.find(rule => rule.type === 'dqpn')).toMatchObject({
                mode: 'fixed',
                value: '1'
            });
        }
    });

    test('IPv6 keeps ADD-PATH and SRv6 in their proper tree branches', async ({ page }) => {
        const profile = profiles[0];
        const prefix = prefixFor(profile);
        await openPage(page, profile);
        await page.getByTestId(`${prefix}-route-count-input`).fill('3');
        await addNode(page, profile, 'addPath');
        await expect(page.getByTestId(`${prefix}-route-pathId-mode`)).toBeVisible();
        await expect(page.getByTestId(`${prefix}-tree-attribute-addPath`)).toHaveCount(0);
        await addNode(page, profile, 'srv6');
        await expect(page.getByTestId(`${prefix}-tree-attribute-srv6`)).toHaveAttribute(
            'data-rule-section',
            'attributes'
        );
        await expect(page.getByTestId(`${prefix}-attribute-endpointBehavior-select`)).toContainText('End.DT6');
        await page.getByTestId(`${prefix}-attribute-value-input`).fill('2001:db8:880::1');
        await expect(page.getByTestId(`${prefix}-route-range-preview`)).toContainText('3 条路由');
        await generate(page, profile);
        await expectGeneratedCount(page, profile, 3);
        expect(payloads.at(-1).attributeRules.find(rule => rule.type === 'srv6').endpointBehavior).toBe(18);
    });

    test('MVPN exposes every type-specific NLRI and keeps Leaf identity separate from RD', async ({ page }) => {
        const profile = profiles.find(item => item.key === 'ipv4-mvpn');
        const prefix = prefixFor(profile);
        await openPage(page, profile);
        const expectedFields = {
            1: ['rd', 'originatingRouterIp'],
            2: ['rd', 'sourceAs'],
            3: ['rd', 'sourceIp', 'groupIp', 'originatingRouterIp'],
            4: ['leafRouteKey', 'originatingRouterIp'],
            5: ['rd', 'sourceIp', 'groupIp'],
            6: ['rd', 'sourceAs', 'sourceIp', 'groupIp'],
            7: ['rd', 'sourceAs', 'sourceIp', 'groupIp']
        };
        for (let type = 1; type <= 7; type++) {
            await selectNlri(page, profile);
            await page.getByTestId(`${prefix}-route-routeType-select`).click();
            await page.getByRole('option', { name: new RegExp(`^Type ${type} ·`) }).click();
            await page.getByTestId(`${prefix}-route-count-input`).fill('2');
            for (const field of ['rd', 'sourceAs', 'sourceIp', 'groupIp', 'originatingRouterIp', 'leafRouteKey'])
                await expect(page.getByTestId(`${prefix}-route-${field}-input`)).toHaveCount(
                    expectedFields[type].includes(field) ? 1 : 0
                );
            await generate(page, profile);
            await expect.poll(() => payloads.at(-1)?.routeType).toBe(type);
            for (const field of ['rd', 'sourceAs', 'sourceIp', 'groupIp', 'originatingRouterIp', 'leafRouteKey'])
                expect(Object.hasOwn(payloads.at(-1), field)).toBe(expectedFields[type].includes(field));
            await expect(page.getByTestId(`${prefix}-route-table-${type}`)).toBeVisible();
        }
    });

    test('QP groups with distinct DQPN coexist while identical NLRI keys block generation', async ({ page }) => {
        const profile = profiles[1];
        const prefix = prefixFor(profile);
        await openPage(page, profile);
        await page.getByTestId(`${prefix}-route-count-input`).fill('1');
        await generate(page, profile);
        await groupAction(page, profile, 'copy');
        await generate(page, profile);
        await expect(page.locator('.nn-toast-error')).toContainText('NLRI 路由键重叠');
        expect(payloads).toHaveLength(1);
        await selectNlri(page, profile);
        await page.getByTestId(`${prefix}-route-dqpn-start`).fill('2');
        await generate(page, profile);
        await expectGeneratedCount(page, profile, 1);
        expect(generated.size).toBe(2);
        await groupAction(page, profile, 'remove');
        await expect(page.locator('.route-group-item')).toHaveCount(1);
        expect(generated.size).toBe(1);
    });
});
