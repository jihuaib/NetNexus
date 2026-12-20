const { test, expect, emitUpdate } = require('./session');
const fs = require('node:fs');
const path = require('node:path');
const cargo = fs.readFileSync(path.resolve(__dirname, '../../rust/Cargo.toml'), 'utf8');
const currentVersion = cargo.match(/\[workspace\.package\]\s+version\s*=\s*"([^"]+)"/u)[1];
const newRelease = {
    version: '5.0.7',
    releaseName: 'NetNexus 5.0.7',
    releaseNotes: 'SNMP 查询体验改进。\n\n## SNMP\n\n- 查询结果展示完整 MIB 路径。\n- 修复 Tree 节点枚举详情。'
};

test.describe('Desktop release notes through the native updater boundary', () => {
    test('shows the available version notes after a manual settings check without marking them seen', async ({
        page,
        desktop
    }, testInfo) => {
        await page.getByRole('button', { name: '更多选项' }).click();
        await page.getByRole('menuitem', { name: '设置', exact: true }).click();
        const settings = page.getByRole('dialog', { name: '设置', exact: true });
        await settings.getByRole('tab', { name: '更新', exact: true }).click();
        await settings.getByRole('button', { name: '检查更新', exact: true }).click();
        await expect.poll(() => desktop.calls).toContain('check');
        await emitUpdate(page, 'checking-for-update');
        await emitUpdate(page, 'update-available', newRelease);

        const dialog = page.getByRole('dialog', { name: '新版本更新内容', exact: true });
        await expect(dialog).toBeVisible();
        await expect(dialog).toContainText('v5.0.7');
        await expect(dialog.locator('.changelog-remote-notes')).toContainText('SNMP 查询体验改进。');
        await expect(dialog.locator('.changelog-remote-notes')).toContainText('查询结果展示完整 MIB 路径。');
        expect(await dialog.locator('.changelog-remote-notes').textContent()).toContain('\n');
        expect(desktop.calls).toEqual(['check']);
        expect(desktop.marks).toEqual([]);

        const screenshot = testInfo.outputPath('update-release-notes.png');
        await page.screenshot({ path: screenshot, animations: 'disabled' });
        await testInfo.attach('update-release-notes', { path: screenshot, contentType: 'image/png' });
        await dialog.getByRole('button', { name: '知道了', exact: true }).click();
        await expect(dialog).toBeHidden();
        await expect(settings).toBeVisible();
        await expect(settings.getByText(currentVersion, { exact: true })).toBeVisible();
    });

    test('opens automatic update notes again from the notification without coupling download and install actions', async ({
        page,
        desktop
    }) => {
        const dialog = page.getByRole('dialog', { name: '新版本更新内容', exact: true });
        const notification = page.locator('.update-notification');
        await emitUpdate(page, 'update-available', newRelease);
        await expect(dialog).toBeVisible();
        await expect(dialog.locator('.changelog-remote-notes')).toContainText('修复 Tree 节点枚举详情。');
        await dialog.getByRole('button', { name: '知道了', exact: true }).click();

        await notification.getByRole('button', { name: '更新内容', exact: true }).click();
        await expect(dialog).toBeVisible();
        await dialog.getByRole('button', { name: '知道了', exact: true }).click();
        await notification.getByText('发现新版本 5.0.7', { exact: true }).click();
        await expect(dialog).toBeVisible();
        await dialog.getByRole('button', { name: '知道了', exact: true }).click();

        await notification.getByRole('button', { name: '下载', exact: true }).click();
        await expect.poll(() => desktop.calls).toContain('download');
        await emitUpdate(page, 'download-started');
        await expect(notification).toContainText('下载进度: 0%');
        await expect(dialog).toBeHidden();
        await emitUpdate(page, 'update-downloaded', newRelease);
        await notification.getByRole('button', { name: '安装', exact: true }).click();
        await expect.poll(() => desktop.calls).toContain('install');
        await expect(dialog).toBeHidden();
        expect(desktop.calls).toEqual(['download', 'install']);
        expect(desktop.marks).toEqual([]);
    });

    test('falls back for missing release notes without retaining the previous version content', async ({
        page,
        desktop
    }) => {
        const launches = [];
        await page.context().route('https://github.com/**', async route => {
            launches.push(route.request().url());
            await route.abort();
        });
        const dialog = page.getByRole('dialog', { name: '新版本更新内容', exact: true });
        await emitUpdate(page, 'update-available', newRelease);
        await expect(dialog.locator('.changelog-remote-notes')).toContainText('SNMP 查询体验改进。');
        await dialog.getByRole('button', { name: '知道了', exact: true }).click();
        await emitUpdate(page, 'update-available', { version: '5.0.8', releaseNotes: null });

        await expect(dialog).toBeVisible();
        await expect(dialog).toContainText('v5.0.8');
        await expect(dialog).toContainText('此版本暂未附带详细更新日志，可前往 GitHub Releases 查看发布说明。');
        await expect(dialog).not.toContainText('SNMP 查询体验改进。');
        await dialog.getByRole('button', { name: 'GitHub Releases', exact: true }).click();
        await expect.poll(() => launches).toEqual(['https://github.com/jihuaib/NetNexus/releases']);
        expect(desktop.calls).toEqual([]);
        expect(desktop.marks).toEqual([]);
    });

    test('does not open notes on failures or no-update results and closes an obsolete update dialog', async ({
        page,
        desktop
    }) => {
        const dialog = page.getByRole('dialog', { name: '新版本更新内容', exact: true });
        await emitUpdate(page, 'checking-for-update');
        await emitUpdate(page, 'update-not-available', { version: currentVersion });
        await expect(dialog).toBeHidden();
        await emitUpdate(page, 'update-error', { error: '更新服务器暂时不可用' });
        await expect(page.locator('.update-notification')).toContainText('更新服务器暂时不可用');
        await expect(dialog).toBeHidden();

        await emitUpdate(page, 'update-available', newRelease);
        await expect(dialog).toBeVisible();
        await emitUpdate(page, 'update-not-available', { version: currentVersion });
        await expect(dialog).toBeHidden();
        await expect(page.locator('.update-notification')).toBeHidden();
        expect(desktop.marks).toEqual([]);
    });
});
