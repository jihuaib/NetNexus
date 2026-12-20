const { test, expect } = require('./server');
const { startBgp } = require('./bgp');
const pageCases = [
    { route: '/#/bgp/route-ipv4', title: 'IPv4-UNC', testPrefix: 'bgp-ipv4' },
    { route: '/#/bgp/route-ipv4-label', title: 'IPv4 Label', testPrefix: 'bgp-ipv4-label' },
    { route: '/#/bgp/route-ipv6', title: 'IPv6-UNC', testPrefix: 'bgp-ipv6' },
    { route: '/#/bgp/route-ipv4-multicast', title: 'IPv4 Multicast', testPrefix: 'bgp-ipv4-multicast' },
    { route: '/#/bgp/route-ipv6-multicast', title: 'IPv6 Multicast', testPrefix: 'bgp-ipv6-multicast' },
    { route: '/#/bgp/route-ipv4-unreachability', title: 'IPv4 Unreachability', testPrefix: 'bgp-ipv4-unreachability' },
    { route: '/#/bgp/route-ipv6-unreachability', title: 'IPv6 Unreachability', testPrefix: 'bgp-ipv6-unreachability' },
    { route: '/#/bgp/route-ipv4-mdt', title: 'IPv4 MDT', testPrefix: 'bgp-ipv4-mdt' },
    { route: '/#/bgp/route-ipv4-mvpn', title: 'IPv4-MVPN', testPrefix: 'bgp-ipv4-mvpn' },
    { route: '/#/bgp/route-ipv6-mvpn', title: 'IPv6-MVPN', testPrefix: 'bgp-ipv6-mvpn' },
    { route: '/#/bgp/route-ipv4-qp', title: 'IPv4-QP', testPrefix: 'bgp-ipv4-qp' },
    { route: '/#/bgp/route-ipv6-qp', title: 'IPv6-QP', testPrefix: 'bgp-ipv6-qp' }
];
test.beforeEach(async ({ app }) => {
    await startBgp(app, [1, 2, 6, 7, 8, 9, 12, 13, 14, 15, 16, 17]);
});
test('renders the route configuration pages', async ({ page, app }) => {
    for (const item of pageCases) {
        await app.goto(item.route.slice(3));
        await expect(page.getByTestId(item.testPrefix + '-route-workspace')).toBeVisible();
        await expect(page.getByText(item.title, { exact: false }).first()).toBeVisible();
    }
});
test('opens separate IPv4 and IPv6 MVPN tabs and keeps the legacy route on IPv4', async ({ page, app }) => {
    await page.setViewportSize({ width: 1920, height: 1080 });
    await app.goto('bgp/route-mvpn');
    const tab = page.getByRole('tab', { name: 'IPv4-MVPN路由', exact: true });
    await expect(page).toHaveURL(/#\/bgp\/route-ipv4-mvpn$/);
    await expect(tab).toHaveAttribute('aria-selected', 'true');

    await page.getByRole('tab', { name: 'IPv6-MVPN路由', exact: true }).click();
    await expect(page).toHaveURL(/#\/bgp\/route-ipv6-mvpn$/);
    await expect(page.getByTestId('bgp-route-ipv6-mvpn-page')).toBeVisible();
    await tab.click();
    await expect(page).toHaveURL(/#\/bgp\/route-ipv4-mvpn$/);
    await expect(page.getByTestId('bgp-route-ipv4-mvpn-page')).toBeVisible();
});
test('uses the orange card-header palette for the RouteViews action', async ({ page, app }) => {
    for (const route of ['/#/bgp/route-ipv4', '/#/bgp/route-ipv6']) {
        await app.goto(route.slice(3));
        await page.evaluate(() => {
            document.documentElement.dataset.theme = 'light';
            document.documentElement.dataset.themePreset = 'orange';
            document.documentElement.style.colorScheme = 'light';
        });

        const importButton = page.getByRole('button', { name: '从 RouteViews 导入', exact: true });
        await expect(importButton).toBeVisible();
        await expect
            .poll(() =>
                importButton.evaluate(button => {
                    const probe = document.createElement('span');
                    probe.style.backgroundColor = 'var(--nn-color-bg-card-head-ghost)';
                    document.body.appendChild(probe);
                    const matches =
                        getComputedStyle(button).backgroundColor === getComputedStyle(probe).backgroundColor;
                    probe.remove();
                    return matches;
                })
            )
            .toBe(true);

        const appearance = await importButton.evaluate(button => {
            const header = button.closest('.nn-card-head');
            const probe = document.createElement('span');
            document.body.appendChild(probe);
            const readToken = (property, token) => {
                probe.style[property] = `var(${token})`;
                return getComputedStyle(probe)[property];
            };
            const parseRgb = color => (color.match(/[\d.]+/gu) || []).slice(0, 3).map(Number);
            const luminance = color => {
                const channels = parseRgb(color).map(value => {
                    const normalized = value / 255;
                    return normalized <= 0.03928 ? normalized / 12.92 : ((normalized + 0.055) / 1.055) ** 2.4;
                });
                return 0.2126 * channels[0] + 0.7152 * channels[1] + 0.0722 * channels[2];
            };
            const contrast = (foreground, background) => {
                const first = luminance(foreground);
                const second = luminance(background);
                return (Math.max(first, second) + 0.05) / (Math.min(first, second) + 0.05);
            };
            const buttonStyle = getComputedStyle(button);
            const snapshot = {
                background: buttonStyle.backgroundColor,
                color: buttonStyle.color,
                border: buttonStyle.borderColor,
                headerBackground: getComputedStyle(header).backgroundColor,
                ghostBackground: readToken('backgroundColor', '--nn-color-bg-card-head-ghost'),
                ghostText: readToken('color', '--nn-color-text-card-head-ghost'),
                ghostBorder: readToken('borderColor', '--nn-color-border-card-head-ghost'),
                contrast: contrast(buttonStyle.color, buttonStyle.backgroundColor)
            };
            probe.remove();
            return snapshot;
        });

        expect(appearance.background).toBe(appearance.ghostBackground);
        expect(appearance.background).not.toBe(appearance.headerBackground);
        expect(appearance.color).toBe(appearance.ghostText);
        expect(appearance.border).toBe(appearance.ghostBorder);
        expect(appearance.contrast).toBeGreaterThanOrEqual(4.5);
    }
});

test('keeps the tree configuration height stable across every route page', async ({ page, app }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    for (const pageCase of pageCases.slice(1)) {
        const prefix = pageCase.testPrefix;
        await app.goto(pageCase.route.slice(3));
        await expect(page.getByTestId(`${prefix}-generate-routes-button`)).toBeEnabled();
        await expect(page.locator('.advanced-config-button')).toHaveCount(0);
        const workspace = page.getByTestId(`${prefix}-route-workspace`);
        const card = page.locator('.bgp-route-card');
        const list = page.locator('.bgp-route-list-card');
        const before = { card: await card.boundingBox(), list: await list.boundingBox() };
        await page.getByTestId(`${prefix}-tree-attribute-asPath`).click();
        await page.getByTestId(`${prefix}-attribute-mode-select`).click();
        await page.getByRole('option', { name: '值列表', exact: true }).click();
        await page.getByTestId(`${prefix}-attribute-values-input`).fill('65001 65002\n65003');
        const after = { card: await card.boundingBox(), list: await list.boundingBox() };
        expect(Math.abs(after.card.height - before.card.height)).toBeLessThanOrEqual(1);
        expect(Math.abs(after.list.y - before.list.y)).toBeLessThanOrEqual(1);
        expect(await workspace.evaluate(element => element.scrollWidth > element.clientWidth + 1)).toBe(false);
        await expect(page.locator('.node-editor-footer')).toBeVisible();
    }
});
