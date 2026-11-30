const { test, expect } = require('../../scripts/e2e-support/electron-test');
const { setupFeaturePagesE2e } = require('../../scripts/e2e-support');

async function installLogSettingsApi(page) {
    const storageKey = `netnexus.e2e.logSettings.${Date.now()}.${Math.random()}`;

    await page.addInitScript(
        ({ key }) => {
            const readState = () => {
                const saved = localStorage.getItem(key);
                return saved ? JSON.parse(saved) : { settings: null, saves: [] };
            };
            const success = data => Promise.resolve({ status: 'success', msg: '', data });
            const settingsApi = {
                getGeneralSettings: () => success(readState().settings),
                saveGeneralSettings: settings => {
                    const state = readState();
                    state.settings = settings;
                    state.saves.push(settings);
                    localStorage.setItem(key, JSON.stringify(state));
                    return success(settings);
                },
                getChangelogState: () => success({ shouldShow: false }),
                markChangelogSeen: () => success(null)
            };
            let commonApi = { ...window.commonApi, ...settingsApi };

            // Preserve these overrides regardless of feature-mock init-script order.
            Object.defineProperty(window, 'commonApi', {
                configurable: true,
                get: () => commonApi,
                set: value => {
                    commonApi = { ...value, ...settingsApi };
                }
            });
            window.__logSettingsE2e = { readState };
        },
        { key: storageKey }
    );
}

async function openGeneralSettings(page) {
    await page.getByRole('button', { name: '更多选项', exact: true }).click();
    await page.getByRole('menuitem', { name: '设置', exact: true }).click();

    const dialog = page.getByRole('dialog', { name: '设置', exact: true });
    await expect(dialog).toBeVisible();
    await expect(dialog.locator('#general-log-max-size')).toBeVisible();
    return dialog;
}

test.describe('Log file settings', () => {
    let harness;

    test.beforeEach(async ({ page }) => {
        harness = await setupFeaturePagesE2e(page);
        await installLogSettingsApi(page);
        await page.goto('/#/tools/packet-parser');
    });

    test.afterEach(async () => {
        await harness?.cleanup();
    });

    test('shows defaults and restores saved limits after reopening the application', async ({ page }) => {
        const dialog = await openGeneralSettings(page);
        const size = dialog.locator('#general-log-max-size');
        const files = dialog.locator('#general-log-max-files');
        await expect(size).toHaveValue('5');
        await expect(files).toHaveValue('3');
        await expect(size).toHaveAttribute('min', '1');
        await expect(size).toHaveAttribute('max', '1024');
        await expect(files).toHaveAttribute('min', '1');
        await expect(files).toHaveAttribute('max', '100');
        await expect(dialog).toContainText('包含当前文件');
        await page.screenshot({ path: test.info().outputPath('log-settings.png'), animations: 'disabled' });

        await size.fill('12');
        await files.fill('7');
        await dialog.getByRole('button', { name: '保存设置', exact: true }).click();
        await expect(page.getByText('设置已保存', { exact: true })).toBeVisible();
        await expect
            .poll(() => page.evaluate(() => window.__logSettingsE2e.readState().saves))
            .toEqual([expect.objectContaining({ logMaxSizeMb: 12, logMaxFiles: 7 })]);

        await page.reload();
        const reopened = await openGeneralSettings(page);
        await expect(reopened.locator('#general-log-max-size')).toHaveValue('12');
        await expect(reopened.locator('#general-log-max-files')).toHaveValue('7');
    });

    for (const field of [
        { id: 'general-log-max-size', message: '日志文件大小需为 1–1024 的整数' },
        { id: 'general-log-max-files', message: '保留日志文件数需为 1–100 的整数' }
    ]) {
        test(`rejects an empty ${field.id} without saving`, async ({ page }) => {
            const dialog = await openGeneralSettings(page);
            await dialog.locator(`#${field.id}`).fill('');
            await dialog.getByRole('button', { name: '保存设置', exact: true }).click();

            await expect(page.getByText(field.message, { exact: true })).toBeVisible();
            expect(await page.evaluate(() => window.__logSettingsE2e.readState())).toEqual({
                settings: null,
                saves: []
            });
            await expect(dialog).toBeVisible();
        });
    }
});
