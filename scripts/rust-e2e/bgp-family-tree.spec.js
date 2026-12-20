const { test, expect } = require('./server');
const { startBgp } = require('./bgp');
const registry = require('../../shared/bgpAttributes.json');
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
async function openPage(page, app, profile) {
    await app.goto(`bgp/route-${profile.key}`);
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
    test('IPv6 keeps ADD-PATH and SRv6 in their proper tree branches', async ({ page, app }) => {
        const profile = profiles[0];
        const prefix = prefixFor(profile);
        const payloads = [];
        page.on('response', response => {
            if (response.url().endsWith('/announce') && response.ok()) payloads.push(response.request().postDataJSON());
        });
        await startBgp(app, [profile.family]);
        await openPage(page, app, profile);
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

    test('MVPN exposes every type-specific NLRI and keeps Leaf identity separate from RD', async ({ page, app }) => {
        const profile = profiles.find(item => item.key === 'ipv4-mvpn');
        const prefix = prefixFor(profile);
        const payloads = [];
        page.on('response', response => {
            if (response.url().endsWith('/announce') && response.ok()) payloads.push(response.request().postDataJSON());
        });
        await startBgp(app, [profile.family]);
        await openPage(page, app, profile);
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
            const response = page.waitForResponse(res => res.url().endsWith('/announce'), { timeout: 10000 });
            await generate(page, profile);
            const result = await response;
            expect(
                result.status(),
                JSON.stringify({ request: result.request().postDataJSON(), result: await result.json() })
            ).toBe(200);
            await expect.poll(() => payloads.at(-1)?.routeType).toBe(type);
            for (const field of ['rd', 'sourceAs', 'sourceIp', 'groupIp', 'originatingRouterIp', 'leafRouteKey'])
                expect(Object.hasOwn(payloads.at(-1), field)).toBe(expectedFields[type].includes(field));
            await expect(page.getByTestId(`${prefix}-route-table-${type}`)).toBeVisible();
        }
    });

    test('QP groups with distinct DQPN coexist while identical NLRI keys block generation', async ({ page, app }) => {
        const profile = profiles[1];
        const prefix = prefixFor(profile);
        const payloads = [];
        page.on('response', response => {
            if (response.url().endsWith('/announce') && response.ok()) payloads.push(response.request().postDataJSON());
        });
        await startBgp(app, [profile.family]);
        await openPage(page, app, profile);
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
        expect((await app.api('bgp/groups')).groups.length).toBe(2);
        await groupAction(page, profile, 'remove');
        await expect(page.locator('.route-group-item')).toHaveCount(1);
        expect((await app.api('bgp/groups')).groups.length).toBe(1);
    });
});
