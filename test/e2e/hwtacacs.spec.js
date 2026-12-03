const { test, expect } = require('../../scripts/e2e-support/electron-test');
const { setupFeaturePagesE2e } = require('../../scripts/e2e-support');

test.describe('HWTACACS+ pages', () => {
    let harness;

    test.beforeEach(async ({ page }) => {
        harness = await setupFeaturePagesE2e(page);
    });

    test.afterEach(async () => {
        await harness?.cleanup();
    });

    test('starts and stops the service, restoring runtime status after reload', async ({ page }, testInfo) => {
        await page.goto('/#/hwtacacs');
        await expect(page).toHaveURL(/#\/hwtacacs\/hwtacacs-config$/u);
        // Collapsed navigation uses the full title as its accessible name.
        await expect(
            page.locator('.main-menu').getByRole('menuitem', { name: /^HWTACACS\+(?:服务器)?$/u })
        ).toHaveAttribute('aria-current', 'page');
        await expect(page.getByRole('tab')).toHaveText(['HWTACACS+配置', '请求日志', '计费会话']);
        await expect(page.getByLabel('配置文件', { exact: true })).toHaveAttribute('readonly', '');
        await expect(page.locator('.nn-helper-text')).toContainText('客户端单独配置的密钥优先');
        const start = page.getByRole('button', { name: '启动服务器', exact: true });
        await expect(start).toBeEnabled();
        for (const field of ['#hwtacacs-max-history', '#hwtacacs-idle-timeout']) {
            await expect(page.locator(field)).toBeVisible();
            expect(await page.locator(field).evaluate(input => input.getBoundingClientRect().width)).toBeGreaterThan(
                90
            );
        }
        await page.locator('#hwtacacs-port').fill('1049');
        await page.locator('#hwtacacs-shared-secret').fill('renderer-test-secret');
        await start.click();
        await expect(page.locator('.status-card')).toContainText('运行中');
        await expect(page.locator('.status-card')).toContainText('1049');
        await expect(start).toBeDisabled();
        const config = await harness.controller.call('hwtacacs.getConfig');
        expect(config.data.sharedSecret).toBe('renderer-test-secret');
        expect(config.data.runtimeStatus.status).toBe('running');
        expect(config.data.port).toBe(1049);
        expect(harness.controller.state.hwtacacs.config).not.toHaveProperty('runtimeStatus');
        expect(
            harness.controller.timeline.some(entry => entry.message === 'renderer API call: hwtacacs.saveConfig')
        ).toBe(true);

        await page.reload();
        await expect(page.locator('.status-card')).toContainText('运行中');
        await expect(page.getByRole('button', { name: '启动服务器', exact: true })).toBeDisabled();
        await expect(page.locator('#hwtacacs-port')).toHaveValue('1049');
        await page.screenshot({ path: testInfo.outputPath('hwtacacs-config.png'), animations: 'disabled' });

        await page.getByRole('button', { name: '停止服务器', exact: true }).click();
        await expect(page.locator('.status-card')).toContainText('已停止');
        await expect(page.getByRole('button', { name: '启动服务器', exact: true })).toBeEnabled();
        await page.getByRole('tab', { name: '请求日志', exact: true }).click();
        await expect(page.locator('.data-table')).not.toContainText('Authentication passed');
        await page.getByRole('tab', { name: '计费会话', exact: true }).click();
        await expect(page.locator('.data-table')).not.toContainText('display version');
    });

    test('validates service fields before saving or starting', async ({ page }) => {
        await page.goto('/#/hwtacacs/hwtacacs-config');
        const start = page.getByRole('button', { name: '启动服务器', exact: true });
        await expect(start).toBeEnabled();
        await page.locator('#hwtacacs-shared-secret').fill('');
        await start.click();
        await expect(page.getByText('共享密钥不能为空', { exact: true })).toBeVisible();
        expect(harness.controller.state.hwtacacs.running).toBe(false);
        await page.locator('#hwtacacs-shared-secret').fill('valid-test-secret');
        await page.locator('#hwtacacs-max-history').fill('');
        await start.click();
        await expect(page.getByText('日志上限范围 1-10000', { exact: true })).toBeVisible();
        expect(harness.controller.state.hwtacacs.running).toBe(false);
        await page.locator('#hwtacacs-max-history').fill('500');
        await page.locator('#hwtacacs-idle-timeout').fill('');
        await start.click();
        await expect(page.getByText('空闲超时范围 1000-3600000 毫秒', { exact: true })).toBeVisible();
        expect(harness.controller.state.hwtacacs.config.sharedSecret).toBe('testing123');
    });

    test('shows request and accounting details and clears request history', async ({ page }, testInfo) => {
        await page.goto('/#/hwtacacs/hwtacacs-request-log');
        await expect(page.getByText('HWTACACS+请求日志', { exact: true })).toBeVisible();
        const requests = page.locator('.data-table');
        await expect(requests).toContainText('Authentication passed');
        await requests.getByRole('button', { name: '详情', exact: true }).click();
        const requestDrawer = page.locator('.nn-drawer-content').filter({ hasText: 'HWTACACS+请求详情' });
        await expect(requestDrawer).toBeVisible();
        await expect(requestDrawer).toContainText('demo');
        await expect(requestDrawer).toContainText('1001');
        await page.screenshot({ path: testInfo.outputPath('hwtacacs-request-detail.png'), animations: 'disabled' });

        await requestDrawer.getByRole('button', { name: '关闭', exact: true }).click();
        await expect(requestDrawer).toBeHidden();
        await page.getByRole('tab', { name: '计费会话', exact: true }).click();
        await expect(requestDrawer).toBeHidden();
        const sessions = page.locator('.data-table');
        await expect(sessions).toContainText('192.0.2.10');
        await sessions.getByRole('button', { name: '详情', exact: true }).click();
        const sessionDrawer = page.locator('.nn-drawer-content').filter({ hasText: 'HWTACACS+会话详情' });
        await expect(sessionDrawer).toBeVisible();
        await expect(sessionDrawer).toContainText('display version');
        await expect(sessionDrawer).toContainText('service=shell, task_id=42');
        await page.screenshot({ path: testInfo.outputPath('hwtacacs-session-detail.png'), animations: 'disabled' });

        await sessionDrawer.getByRole('button', { name: '关闭', exact: true }).click();
        await expect(sessionDrawer).toBeHidden();
        await page.getByRole('tab', { name: '请求日志', exact: true }).click();
        await expect(sessionDrawer).toBeHidden();
        await page.getByRole('button', { name: '清空历史', exact: true }).click();
        await expect(requests).not.toContainText('Authentication passed');
        expect(harness.controller.state.hwtacacs.requests).toEqual([]);
        expect(harness.controller.state.hwtacacs.sessions).toHaveLength(1);
    });

    test('bounds live request rows and receives accounting updates through unified events', async ({ page }) => {
        const state = harness.controller.state.hwtacacs;
        state.config.maxHistory = 3;
        await page.goto('/#/hwtacacs/hwtacacs-request-log');
        const table = page.locator('.data-table');
        await expect(table).toContainText('Authentication passed');
        for (let id = 2; id <= 6; id += 1) {
            const record = { ...state.requests[0], id, userName: `event-user-${id}`, message: `live-request-${id}` };
            state.requests = [record, ...state.requests].slice(0, 3);
            harness.controller.emitEvent('hwtacacs:event', {
                status: 'success',
                data: { type: 1, data: record, stats: { requestCount: state.requests.length, sessionCount: 1 } }
            });
            await expect(table).toContainText(`live-request-${id}`);
        }
        await expect(table).not.toContainText('live-request-3');
        await expect(table.locator('tbody tr')).toHaveCount(3);
        await page.getByRole('tab', { name: '计费会话', exact: true }).click();
        await expect(table).toContainText('demo');
        const updated = { ...state.sessions[0], command: 'display current-configuration', lastStatusText: 'Watchdog' };
        state.sessions = [updated];
        harness.controller.emitEvent('hwtacacs:event', {
            status: 'success',
            data: { type: 4, data: { sessions: [updated], sessionCount: 1 } }
        });
        await expect(table).toContainText('Watchdog');
        await table.getByRole('button', { name: '详情', exact: true }).click();
        await expect(page.locator('.nn-drawer-content')).toContainText('display current-configuration');
    });
});
