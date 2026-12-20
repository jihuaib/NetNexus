const { test, expect } = require('./server');
const { startBgp, waitForRoutes } = require('./bgp');
const profiles = [
    { key: 'vpnv4', family: 4, configName: 'Vpnv4RouteConfig', prefix: '10.60.0.0', mask: '24' },
    { key: 'vpnv6', family: 5, configName: 'Vpnv6RouteConfig', prefix: '2001:db8:60::', mask: '64' }
];
const field = (page, profile, key) => page.getByTestId(`bgp-${profile}-route-${key}-input`);
const generateButton = (page, profile) => page.getByTestId(`bgp-${profile}-generate-routes-button`);

async function selectOption(page, testId, label) {
    await page.getByTestId(testId).click();
    await page.getByRole('option', { name: label, exact: true }).click();
}
async function activeRuleNode(page, profile, type) {
    const prefix = `bgp-${profile}`;
    const groupId = await page.getByTestId(`${prefix}-route-workspace`).getAttribute('data-active-group-id');
    const ruleId = await page.getByTestId(`${prefix}-tree-group-${groupId}`).evaluate((title, testId) => {
        for (let row = title.closest('[role="treeitem"]').nextElementSibling; row; row = row.nextElementSibling) {
            if (row.querySelector('.route-group-item')) break;
            const node = row.querySelector(`[data-testid="${testId}"]`);
            if (node) return node.dataset.ruleId;
        }
        return null;
    }, `${prefix}-tree-attribute-${type}`);
    expect(ruleId, `active ${profile} group must have a ${type} node`).toBeTruthy();
    return page.locator(`[data-testid="${prefix}-tree-attribute-${type}"][data-rule-id="${ruleId}"]`);
}

async function selectNlri(page, profile) {
    const prefix = `bgp-${profile}`;
    const group = await page.getByTestId(`${prefix}-route-workspace`).getAttribute('data-active-group-id');
    await page.getByTestId(`${prefix}-tree-nlri-${group}`).click();
}

async function ruleControls(page, profile, type) {
    const prefix = `bgp-${profile}`;
    const attribute = await page.getByTestId(`${prefix}-tree-attribute-${type}`).count();
    if (attribute) {
        await (await activeRuleNode(page, profile, type)).click();
        return {
            mode: `${prefix}-attribute-mode-select`,
            id: key => `${prefix}-attribute-${key}-input`,
            fixed: '固定值'
        };
    }
    await selectNlri(page, profile);
    return { mode: `${prefix}-route-${type}-mode`, id: key => `${prefix}-route-${type}-${key}`, fixed: '固定' };
}

async function configureRuleNode(page, profile, type, mode, values) {
    const controls = await ruleControls(page, profile, type);
    await selectOption(page, controls.mode, mode === '固定值' ? controls.fixed : mode);
    for (const [key, value] of Object.entries(values)) await page.getByTestId(controls.id(key)).fill(value);
}

async function expectRuleNodeValues(page, profile, type, mode, values) {
    const controls = await ruleControls(page, profile, type);
    await expect(page.getByTestId(controls.mode)).toContainText(mode === '固定值' ? controls.fixed : mode);
    for (const [key, value] of Object.entries(values))
        await expect(page.getByTestId(controls.id(key))).toHaveValue(value);
}

const evpnTypeNames = [
    'Ethernet Auto-Discovery',
    'MAC/IP Advertisement',
    'Inclusive Multicast Ethernet Tag',
    'Ethernet Segment',
    'IP Prefix'
];
const evpnForwardingNodes = ['label', 'label2', 'vni', 'vni2', 'srv6L2', 'srv6L3'];

const selectEvpnRoot = page => selectNlri(page, 'evpn');
async function selectEvpnType(page, type) {
    await selectEvpnRoot(page);
    await selectOption(page, 'bgp-evpn-route-routeType-select', `Type ${type} · ${evpnTypeNames[type - 1]}`);
}
async function selectEvpnEncapsulation(page, encapsulation) {
    await selectEvpnRoot(page);
    await selectOption(page, 'bgp-evpn-route-encapsulationType-select', encapsulation);
}
function expectOnlyEvpnRules(payload, types) {
    const forwarding = payload.nlriRules.filter(rule => evpnForwardingNodes.includes(rule.type));
    expect(forwarding.map(rule => rule.type).sort()).toEqual([...types].sort());
    for (const key of ['rd', 'label', 'label2', 'vni', 'vni2']) expect(payload).not.toHaveProperty(key);
    expect(payload.attributeRules.some(rule => ['rd', ...evpnForwardingNodes].includes(rule.type))).toBe(false);
    if (payload.encapsulationType === 'srv6')
        expect(payload.nlriRules.find(rule => rule.type === 'mpNextHop')).toMatchObject({
            mode: 'fixed',
            value: '2001:db8::1'
        });
}

async function dismissToasts(page) {
    const closeButtons = page.locator('.nn-toast:not(.nn-toast-leaving) .nn-toast-close');
    while (await closeButtons.count()) await closeButtons.first().click();
    await expect(page.locator('.nn-toast')).toHaveCount(0);
}
async function generate(page, profile) {
    await dismissToasts(page);
    await generateButton(page, profile).click();
    await expect(page.locator('.nn-toast-success')).toContainText('路由生成成功');
    await expect(generateButton(page, profile)).toBeEnabled();
    await expect(page.locator('.nn-toast-error')).toHaveCount(0);
}
async function groupAction(page, profile, action) {
    const prefix = `bgp-${profile}`;
    const groupId = await page.getByTestId(`${prefix}-route-workspace`).getAttribute('data-active-group-id');
    await page.getByTestId(`${prefix}-tree-group-${groupId}`).click({ button: 'right' });
    await expect(page.getByTestId(`${prefix}-group-context-menu`)).toBeVisible();
    await page.getByTestId(`${prefix}-${action}-group-button`).click();
}

for (const profile of profiles) {
    test(`${profile.key} builds labeled RD routes and restores independent groups`, async ({ page, app }) => {
        const payloads = [];
        page.on('request', req => {
            if (req.url().endsWith('/announce')) payloads.push(req.postDataJSON());
        });
        const prefix = `bgp-${profile.key}`;
        await startBgp(app, [profile.family]);
        await app.goto(`bgp/route-${profile.key}`);
        await expect(generateButton(page, profile.key)).toBeEnabled();
        await selectNlri(page, profile.key);
        await field(page, profile.key, 'prefix').fill(profile.prefix);
        await field(page, profile.key, 'mask').fill(profile.mask);
        await field(page, profile.key, 'count').fill('2');
        await expect(field(page, profile.key, 'rd')).toHaveCount(0);
        await expect(page.getByTestId(`${prefix}-route-labelMode-select`)).toHaveCount(0);
        await configureRuleNode(page, profile.key, 'rd', '固定值', { value: '65000:100' });
        await configureRuleNode(page, profile.key, 'label', '递增', { start: '20000', step: '5' });
        await generate(page, profile.key);
        await expect.poll(() => payloads.length).toBe(1);
        expect(payloads[0]).toMatchObject({
            addressFamily: profile.family,
            nlriRules: expect.arrayContaining([
                expect.objectContaining({ type: 'rd', mode: 'fixed', value: '65000:100' }),
                expect.objectContaining({ type: 'label', mode: 'increment', start: '20000', step: '5' })
            ])
        });
        const routes = (await waitForRoutes(app, profile.family, 2)).list;
        expect(routes.map(route => route.rd)).toEqual(['65000:100', '65000:100']);
        expect(routes.map(route => route.label)).toEqual([20000, 20005]);
        await expect(page.getByTestId(`${prefix}-route-table`)).toContainText('65000:100');

        await page.getByTestId(`${prefix}-add-group-button`).click();
        await configureRuleNode(page, profile.key, 'rd', '固定值', { value: '65000:200' });
        await selectNlri(page, profile.key);
        await field(page, profile.key, 'count').fill('1');
        await generate(page, profile.key);
        await expect.poll(() => payloads.length).toBe(2);
        const saved = (await app.api('bgp/config/' + profile.configName)).config;
        expect(saved.routeWorkspace.groups).toHaveLength(2);
        expect(saved.routeWorkspace.profile).toBe(profile.key);
        await page.reload();
        await expect(generateButton(page, profile.key)).toBeEnabled();
        await expectRuleNodeValues(page, profile.key, 'rd', '固定值', { value: '65000:200' });
        await page.locator('.route-group-item').last().click();
        await expect(page.getByTestId(`${prefix}-route-group-name`)).toHaveValue('路由组 2');
        await groupAction(page, profile.key, 'withdraw');
        await waitForRoutes(app, profile.family, 2);
        await groupAction(page, profile.key, 'remove');
        await expect(page.getByTestId(`${prefix}-route-group-name`)).toHaveValue('路由组 1');
        await expect(page.getByTestId(`${prefix}-route-table`)).toContainText('20005');
    });
}
test('EVPN builds all five types, VXLAN VNIs, and mixed group results', async ({ page, app }) => {
    const payloads = [];
    page.on('request', req => {
        if (req.url().endsWith('/announce')) payloads.push(req.postDataJSON());
    });
    test.setTimeout(60000);
    await startBgp(app, [3]);
    await app.goto('bgp/route-evpn');
    await expect(generateButton(page, 'evpn')).toBeEnabled();
    await expect(field(page, 'evpn', 'rd')).toHaveCount(0);
    await configureRuleNode(page, 'evpn', 'rd', '固定值', { value: '65000:100' });
    await selectNlri(page, 'evpn');
    await field(page, 'evpn', 'count').fill('2');
    await selectEvpnEncapsulation(page, 'VXLAN');
    await configureRuleNode(page, 'evpn', 'vni', '固定值', { value: '10000' });
    for (let type = 1; type <= 5; type++) {
        await selectEvpnType(page, type);
        await expect(page.getByTestId('bgp-evpn-route-encapsulationType-select')).toContainText('VXLAN');
        await expect(page.getByTestId('bgp-evpn-tree-field-encapsulationType')).toHaveCount(0);
        await expect(field(page, 'evpn', 'rd')).toHaveCount(0);
        await expect(field(page, 'evpn', 'count')).toHaveValue('2');
        const steppedField =
            type === 1 ? 'ethernetTagId' : type === 2 ? 'macAddress' : type === 5 ? 'prefix' : 'originatingRouterIp';
        await expect(page.getByTestId(`bgp-evpn-route-${steppedField}-step`)).toBeVisible();
        await expect(page.getByTestId('bgp-evpn-route-macAddress-step')).toHaveCount(type === 2 ? 1 : 0);
        await expect(field(page, 'evpn', 'esi')).toHaveCount(type === 3 ? 0 : 1);
        await expect(page.getByTestId('bgp-evpn-tree-field-esi')).toHaveCount(0);
        if (type === 2) await field(page, 'evpn', 'ipAddress').fill('');
        if (type === 5) {
            await field(page, 'evpn', 'prefix').fill('2001:db8:200::');
            await field(page, 'evpn', 'mask').fill('64');
            await expect(field(page, 'evpn', 'gatewayIp')).toBeVisible();
            await expect(page.getByTestId('bgp-evpn-tree-field-gatewayIp')).toHaveCount(0);
            await field(page, 'evpn', 'gatewayIp').fill('::');
        }
        await expect(field(page, 'evpn', 'label')).toHaveCount(0);
        await expect(field(page, 'evpn', 'vni')).toHaveCount(0);
        await configureRuleNode(page, 'evpn', 'rd', '固定值', {
            value: type === 4 ? '192.0.2.1:100' : '65000:100'
        });
        if (type !== 4) {
            if (type === 3) {
                await expect(page.getByTestId('bgp-evpn-tree-attribute-vni')).toHaveAttribute(
                    'data-rule-section',
                    'attributes'
                );
            } else {
                await expect(page.getByTestId('bgp-evpn-route-vni-mode')).toBeVisible();
                await expect(page.getByTestId('bgp-evpn-tree-attribute-vni')).toHaveCount(0);
            }
            await configureRuleNode(page, 'evpn', 'vni', '固定值', { value: '10000' });
        }
        await generate(page, 'evpn');
        await expect.poll(() => payloads.length).toBe(type);
        expect(payloads[type - 1]).toMatchObject({
            addressFamily: 3,
            routeType: type,
            encapsulationType: 'vxlan'
        });
        expect(payloads[type - 1].nlriRules.find(rule => rule.type === 'rd').value).toBe(
            type === 4 ? '192.0.2.1:100' : '65000:100'
        );
        expectOnlyEvpnRules(payloads[type - 1], type === 4 ? [] : ['vni']);
        const rows = (await waitForRoutes(app, 3, 2)).list;
        expect(rows.every(row => row.rd === (type === 4 ? '192.0.2.1:100' : '65000:100'))).toBe(true);
        if (type !== 4)
            expect(
                rows.map(row => Number(row.vni)),
                'VNI for type ' + type
            ).toEqual([10000, 10000]);
        if (type !== 5) expect(payloads[type - 1]).not.toHaveProperty('prefix');
    }
    await page.getByTestId('bgp-evpn-add-group-button').click();
    await selectNlri(page, 'evpn');
    await field(page, 'evpn', 'count').fill('2');
    await generate(page, 'evpn');
    await expect.poll(() => payloads.length).toBe(6);
    await expect(page.getByTestId('bgp-evpn-route-table')).toContainText('2001:db8:200::/64');
    await expect(page.getByTestId('bgp-evpn-route-table')).toContainText('02:00:00:00:00:01');
    await page.reload();
    await expect(generateButton(page, 'evpn')).toBeEnabled();
    expect((await app.api('bgp/config/EvpnRouteConfig')).config.routeWorkspace.groups).toHaveLength(2);
    await groupAction(page, 'evpn', 'withdraw');
    await waitForRoutes(app, 3, 2);
    await expect(page.getByTestId('bgp-evpn-route-table')).toContainText('2001:db8:200::/64');
});

async function selectFamily(page, testId, label) {
    const select = page.getByTestId(testId);
    await select.press('ArrowDown');
    await page.getByRole('option', { name: label, exact: true }).click();
    await select.press('Escape');
    await expect(select.getByRole('button', { name: `移除 ${label}`, exact: true })).toBeVisible();
}

for (const transport of ['ipv4', 'ipv6']) {
    test(`${transport} peer selects and persists VPNv4 VPNv6 EVPN capabilities`, async ({ page, app }) => {
        await startBgp(app, [1, 2, 4, 5, 3]);
        await app.goto('bgp/bgp-peer-config');
        await page.getByRole('tab', { name: transport === 'ipv4' ? 'IPv4邻居' : 'IPv6邻居', exact: true }).click();
        const testId = `bgp-${transport}-peer-address-family-select`;
        for (const label of ['VPNv4', 'VPNv6', 'EVPN']) await selectFamily(page, testId, label);
        await page.getByTestId(`bgp-config-${transport}-peer-button`).click();
        const name = transport === 'ipv4' ? 'Ipv4PeerConfig' : 'Ipv6PeerConfig';
        const key = transport === 'ipv4' ? 'addressFamily' : 'addressFamilyIpv6';
        await expect
            .poll(async () => (await app.api('bgp/config/' + name)).config?.[key])
            .toEqual([transport === 'ipv4' ? 1 : 2, 4, 5, 3]);
        await page.reload();
        await page.getByRole('tab', { name: transport === 'ipv4' ? 'IPv4邻居' : 'IPv6邻居', exact: true }).click();
        for (const label of ['VPNv4', 'VPNv6', 'EVPN'])
            await expect(
                page.getByTestId(testId).getByRole('button', { name: `移除 ${label}`, exact: true })
            ).toBeVisible();
        await expect(page.locator('.nn-toast-error')).toHaveCount(0);
    });
}
