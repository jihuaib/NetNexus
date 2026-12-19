const { test, expect } = require('../../scripts/e2e-support/electron-test');
const { expectAnyTextVisible, setupFeaturePagesE2e, verifyPage } = require('../../scripts/e2e-support');

const pageCases = [
    { route: '/#/tools/packet-parser', title: '报文解析器' },
    { route: '/#/tools/port-monitor', title: '端口连接列表', expectText: '3000' },
    { route: '/#/tools/network-info', title: '网络信息', expectText: 'NetNexus E2E Interface' },
    { route: '/#/tools/tcp-ao-mac', title: 'TCP-AO MAC 计算器' },
    { route: '/#/tools/http-api-tester', title: 'HTTP API测试', expectText: 'Mock Status' }
];

test.describe('Tools pages', () => {
    let harness;

    test.beforeEach(async ({ page }) => {
        harness = await setupFeaturePagesE2e(page);
    });

    test.afterEach(async () => {
        if (harness) {
            await harness.cleanup();
        }
    });

    test('renders tool pages with mock data', async ({ page }) => {
        for (const pageCase of pageCases) {
            await verifyPage(test, page, pageCase);
        }
    });

    test('renders network route info with mock routes', async ({ page }) => {
        await page.goto('/#/tools/network-info');
        await expectAnyTextVisible(page, '网络信息', { timeout: 10000 });

        await page.getByText('路由信息').click();

        await expectAnyTextVisible(page, '0.0.0.0/0', { timeout: 10000 });
        await expectAnyTextVisible(page, '10.0.0.1', { timeout: 10000 });
        await expectAnyTextVisible(page, '2001:db8::/64', { timeout: 10000 });
        await expectAnyTextVisible(page, 'fe80::1', { timeout: 10000 });
    });

    test('validates, creates and deletes a dual-stack VLAN subinterface', async ({ page }) => {
        await page.goto('/#/tools/network-info');
        await expectAnyTextVisible(page, 'NetNexus E2E Interface');
        const calls = method =>
            harness.controller.timeline.filter(e => e.message === 'renderer API call: native.' + method);
        expect(calls('getVlanInterfaces')).toHaveLength(0);
        await page.getByText('VLAN 子接口', { exact: true }).click();
        const create = page.getByRole('button', { name: '创建子接口' });
        await create.click();
        await page.getByText('选择父接口', { exact: true }).click();
        await page.getByRole('option', { name: 'e2e0', exact: true }).click();
        const id = page.getByPlaceholder('1–4094');
        const ipv4 = page.getByPlaceholder('可选，例如 192.0.2.1/24');
        const submit = page.getByRole('button', { name: '创建', exact: true });
        await id.fill('4095');
        await ipv4.fill('192.0.2.1/0');
        await submit.click();
        await expect(page.getByText('请输入 1–4094 的整数')).toBeVisible();
        await expect(page.getByText('请输入 IPv4 地址和前缀长度（1–32）')).toBeVisible();
        expect(calls('createVlanInterface')).toHaveLength(0);

        await id.fill('100');
        await ipv4.fill('192.0.2.1/24');
        await page.getByPlaceholder('可选，例如 2001:db8::1/64').fill('2001:db8::1/64');
        await submit.click();
        const row = page.locator('.vlan-table .nn-table-row').filter({ hasText: 'e2e0.100' });
        await expect(row).toContainText('192.0.2.1/24');
        await expect(row).toContainText('2001:db8::1/64');
        expect(calls('createVlanInterface')).toHaveLength(1);
        await row.getByRole('button', { name: '删除' }).click();
        await expect(page.getByText(/删除系统子接口 e2e0\.100/)).toBeVisible();
        expect(calls('deleteVlanInterface')).toHaveLength(0);
        await page.locator('.nn-popconfirm-popup').getByRole('button', { name: '删除' }).click();
        await expect(row).toHaveCount(0);
        expect(calls('deleteVlanInterface')).toHaveLength(1);
    });

    test('explains missing VLAN prerequisites on macOS and Windows', async ({ page }) => {
        const vlan = harness.controller.state.native.vlan;
        Object.assign(vlan, { platform: 'darwin', parents: [] });
        await page.goto('/#/tools/network-info');
        await page.getByText('VLAN 子接口', { exact: true }).click();
        await expect(page.getByText(/请连接支持 802.1Q 的以太网适配器/)).toBeVisible();
        const create = page.getByRole('button', { name: '创建子接口' });
        await expect(create).toBeDisabled();
        vlan.platform = 'win32';
        await page.locator('.vlan-toolbar').getByRole('button', { name: '刷新' }).click();
        await expect(page.getByText(/请先在 Hyper-V 管理器中创建外部虚拟交换机/)).toBeVisible();
        await expect(create).toBeDisabled();
    });

    test('keeps the network interface toolbar on one row and renders an empty MAC as text', async ({ page }) => {
        await page.setViewportSize({ width: 640, height: 800 });
        await page.goto('/#/tools/network-info');
        await expectAnyTextVisible(page, 'NetNexus E2E Interface', { timeout: 10000 });

        const toolbar = page.locator('.network-interface-toolbar');
        const interfaceSelect = toolbar.locator('.network-interface-select');
        const refreshButton = toolbar.getByRole('button', { name: '刷新', exact: true });
        await expect(toolbar).toHaveCSS('flex-wrap', 'nowrap');

        const toolbarBox = await toolbar.boundingBox();
        const selectBox = await interfaceSelect.boundingBox();
        const refreshBox = await refreshButton.boundingBox();
        expect(
            Math.abs(selectBox.y + selectBox.height / 2 - (refreshBox.y + refreshBox.height / 2))
        ).toBeLessThanOrEqual(1);
        expect(selectBox.x).toBeGreaterThanOrEqual(toolbarBox.x - 1);
        expect(refreshBox.x + refreshBox.width).toBeLessThanOrEqual(toolbarBox.x + toolbarBox.width + 1);

        await interfaceSelect.click();
        await page.getByRole('option', { name: 'No MAC Interface (e2e1)', exact: true }).click();

        const emptyMacRow = page.locator('.network-info-table .nn-table-row').filter({ hasText: 'No MAC Interface' });
        const emptyMacCell = emptyMacRow.locator('.nn-table-cell').nth(2);
        await expect(emptyMacCell).toHaveText('-');
        await expect(emptyMacCell.locator('.nn-tag')).toHaveCount(0);
    });

    test('keeps the port table scrollable with native scrollbars', async ({ page }) => {
        await page.setViewportSize({ width: 1000, height: 800 });
        await page.goto('/#/tools/port-monitor');
        await expectAnyTextVisible(page, '3000', { timeout: 10000 });

        const tableContent = page.locator('.port-table .nn-table-content');
        const tableHeaders = page.locator('.port-table .nn-table-thead .nn-table-cell');
        const processHeader = tableHeaders.filter({ hasText: '进程名' });
        const actionHeader = tableHeaders.filter({ hasText: '操作' });
        await expect(tableContent).toBeVisible();

        await page.addStyleTag({ content: '.port-table .nn-table-content { max-height: 40px !important; }' });
        const initialGeometry = await tableContent.evaluate(element => ({
            clientHeight: element.clientHeight,
            clientWidth: element.clientWidth,
            scrollHeight: element.scrollHeight,
            scrollWidth: element.scrollWidth,
            scrollLeft: element.scrollLeft,
            scrollTop: element.scrollTop
        }));
        expect(initialGeometry.scrollWidth).toBeGreaterThanOrEqual(1058);
        expect(initialGeometry.scrollWidth - initialGeometry.clientWidth).toBeGreaterThan(100);
        expect(initialGeometry.scrollHeight - initialGeometry.clientHeight).toBeGreaterThan(0);
        expect(initialGeometry.scrollLeft).toBe(0);
        expect(initialGeometry.scrollTop).toBe(0);
        expect((await processHeader.boundingBox()).width).toBeGreaterThanOrEqual(178);

        await expect(tableContent).not.toHaveClass(/nn-scrollbar-[xy]-active/u);

        const verticalScroll = await tableContent.evaluate(element => {
            const previousScrollTop = element.scrollTop;
            element.scrollTop = Math.min(20, element.scrollHeight - element.clientHeight);
            element.dispatchEvent(new Event('scroll'));
            return { previousScrollTop, scrollTop: element.scrollTop };
        });
        expect(verticalScroll.scrollTop).toBeGreaterThan(verticalScroll.previousScrollTop);
        await expect(tableContent).not.toHaveClass(/nn-scrollbar-[xy]-active/u);

        await tableContent.hover();
        await page.mouse.wheel(500, 0);
        await expect
            .poll(() =>
                tableContent.evaluate(element => element.scrollWidth - element.clientWidth - element.scrollLeft)
            )
            .toBeLessThanOrEqual(1);
        await expect(tableContent).not.toHaveClass(/nn-scrollbar-[xy]-active/u);

        const contentBox = await tableContent.boundingBox();
        const processBox = await processHeader.boundingBox();
        const actionBox = await actionHeader.boundingBox();
        expect(processBox.x).toBeGreaterThanOrEqual(contentBox.x - 1);
        expect(processBox.x + processBox.width).toBeLessThanOrEqual(actionBox.x + 1);
        expect(actionBox.x).toBeGreaterThanOrEqual(contentBox.x - 1);
        expect(actionBox.x + actionBox.width).toBeLessThanOrEqual(contentBox.x + contentBox.width + 1);
    });
});
