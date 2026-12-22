const { test, expect } = require('../../scripts/e2e-support/electron-test');
const { setupFeaturePagesE2e } = require('../../scripts/e2e-support');

function mockLldp() {
    const config = JSON.parse(sessionStorage.getItem('mockLldpConfig'));
    const data = { running: false, config, neighbors: [], txCount: 0, rxCount: 0, error: '' };
    const success = () => ({ status: 'success', data: structuredClone(data) });
    const nic = { id: 'eth0', name: 'Ethernet', mac: '02:00:00:00:00:01', addresses: ['192.0.2.1'] };
    const neighbor = {
        id: 'switch-1',
        sourceMac: '02:00:00:00:00:02',
        chassisId: '02:00:00:00:00:02',
        chassisSubtype: 4,
        portId: 'GE0/0/1',
        portSubtype: 5,
        ttl: 120,
        remaining: 112,
        systemName: 'Access-SW01',
        systemDescription: 'Access Switch',
        portDescription: 'Lab uplink',
        managementAddress: '192.0.2.2',
        capabilities: ['Bridge', 'Router'],
        lastSeen: Date.now()
    };
    let pendingFrame = false;
    window.lldpApi = {
        mock: true,
        async listInterfaces() {
            return { status: 'success', data: [nic] };
        },
        async getState() {
            if (pendingFrame) {
                pendingFrame = false;
                data.neighbors = [neighbor];
                data.rxCount++;
            }
            return success();
        },
        async start(config) {
            if (config.mode === 'both' && !config.systemName.trim()) {
                return { status: 'error', msg: '请填写系统名称' };
            }
            pendingFrame = true;
            sessionStorage.setItem('mockLldpConfig', JSON.stringify(config));
            Object.assign(data, { config, running: true, rxCount: 0, txCount: config.mode === 'both' ? 1 : 0 });
            return success();
        },
        async stop() {
            pendingFrame = false;
            data.running = false;
            data.neighbors = [];
            return success();
        },
        async clearNeighbors() {
            data.neighbors = [];
            return success();
        }
    };
}

test.describe('LLDP', () => {
    let harness;
    test.beforeEach(async ({ page }) => {
        harness = await setupFeaturePagesE2e(page);
        await page.addInitScript(mockLldp);
        await page.setViewportSize({ width: 1440, height: 900 });
    });
    test.afterEach(async () => {
        await harness.cleanup();
    });

    test('listens by default and shows the latest direct neighbor until cleared', async ({ page }) => {
        await page.goto('/#/ntp');
        expect(await page.evaluate(() => window.lldpApi.mock)).toBe(true);
        await page.locator('.main-menu').getByRole('menuitem', { name: 'LLDP' }).click();
        await expect(page).toHaveURL(/#\/lldp\/lldp-config$/u);
        await page.getByRole('button', { name: '开始发现' }).click();
        await expect(page.getByText('Access-SW01')).toBeVisible();
        await expect(page.getByText('接收 1 帧 · 发送 0 帧')).toBeVisible();
        await page.getByRole('button', { name: '详情' }).click();
        const dialog = page.getByRole('dialog', { name: 'LLDP 邻居详情' });
        await expect(dialog.getByText('Lab uplink')).toBeVisible();
        await page.keyboard.press('Escape');
        await expect(dialog).toBeHidden();
        await page.getByRole('button', { name: '清空邻居' }).click();
        await expect(page.getByText('Access-SW01')).toHaveCount(0);
        await page.getByRole('button', { name: '停止' }).click();
        await expect(page.getByRole('button', { name: '开始发现' })).toBeEnabled();
        await page.reload();
        await page.getByText('模拟设备并发现', { exact: true }).click();
        await expect(page.getByLabel('端口 ID')).toHaveValue('Ethernet');
    });

    test('recovers from unavailable interfaces and derives identity from the selected adapter', async ({ page }) => {
        await page.goto('/#/lldp');
        expect(await page.evaluate(() => window.lldpApi.mock)).toBe(true);
        const refresh = page.getByRole('button', { name: '刷新网卡' });
        await expect(refresh).toBeEnabled();
        await page.evaluate(() => {
            const adapters = [
                { id: 'eth0', name: 'Ethernet', mac: '02:00:00:00:00:01', addresses: [] },
                { id: 'eth1', name: 'Ethernet2', mac: '02:00:00:00:00:10', addresses: [] }
            ];
            let retry = false;
            window.lldpApi.listInterfaces = async () => {
                if (retry) return { status: 'success', data: adapters };
                retry = true;
                return { status: 'error', msg: '网卡不可用' };
            };
        });
        await refresh.click();
        await expect(page.getByText('网卡不可用')).toBeVisible();
        await expect(page.getByRole('button', { name: '开始发现' })).toBeDisabled();
        await refresh.click();
        await page.getByLabel('本地网卡').click();
        await page.getByRole('option', { name: /Ethernet2/ }).click();
        await page.getByText('模拟设备并发现', { exact: true }).click();
        await expect(page.getByLabel('机箱 ID')).toHaveValue('02:00:00:00:00:10');
        await expect(page.getByLabel('端口 ID')).toHaveValue('Ethernet2');
    });

    test('advertises only with explicit simulation settings and keeps state when navigating', async ({ page }) => {
        await page.goto('/#/lldp');
        expect(await page.evaluate(() => window.lldpApi.mock)).toBe(true);
        await page.getByText('模拟设备并发现', { exact: true }).click();
        await expect(page.getByLabel('机箱 ID')).toHaveValue('02:00:00:00:00:01');
        await expect(page.getByLabel('端口 ID')).toHaveValue('Ethernet');
        await page.getByLabel('系统名称').fill('');
        await page.getByRole('button', { name: '启动模拟' }).click();
        await expect(page.getByText('请填写系统名称')).toBeVisible();
        await page.getByLabel('系统名称').fill('NetNexus-Lab');
        await page.getByLabel('管理地址').fill('192.0.2.1');
        await page.getByLabel('端口描述').fill('Access-SW01 GE0/0/1');
        await page.getByLabel('系统描述').fill('LLDP test station');
        await page.getByRole('button', { name: '启动模拟' }).click();
        await expect(page.getByText('接收 1 帧 · 发送 1 帧')).toBeVisible();
        await expect(page.getByLabel('系统名称')).toBeDisabled();
        const request = await page.evaluate(() => JSON.parse(sessionStorage.getItem('mockLldpConfig')));
        expect(request).toMatchObject({
            mode: 'both',
            interfaceId: 'eth0',
            systemName: 'NetNexus-Lab',
            managementAddress: '192.0.2.1',
            interval: 30,
            ttl: 120
        });
        await page.locator('.main-menu').getByRole('menuitem', { name: 'NTP' }).click();
        await expect(page.getByText('NTP服务器配置', { exact: true })).toBeVisible();
        await page.locator('.main-menu').getByRole('menuitem', { name: 'LLDP' }).click();
        await expect(page.getByText('Access-SW01')).toBeVisible();
        await expect(page.getByLabel('系统名称')).toHaveValue('NetNexus-Lab');
        await page.getByRole('button', { name: '停止' }).click();
        await expect(page.getByLabel('系统名称')).toBeEnabled();
    });
});
