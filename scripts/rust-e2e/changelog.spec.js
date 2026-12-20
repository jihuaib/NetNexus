// Browser coverage for test/e2e/changelog.spec.js. First-launch tracking,
// version changes and update settings are desktop-only.
const fs = require('node:fs');
const path = require('node:path');
const { test, expect } = require('./server');
const notesByVersion = require('../../src/data/releaseNotes.json');
const manifest = fs.readFileSync(path.join(__dirname, '../../rust/Cargo.toml'), 'utf8');
const [, currentVersion] = manifest.match(/\[workspace\.package\]\s+version\s*=\s*"([^"]+)"/u);
const currentRelease = notesByVersion[currentVersion];

async function openAbout(page, app) {
    await app.goto('tools/packet-parser');
    await page.getByRole('link', { name: '关于', exact: true }).click();
    const about = page.getByRole('dialog', { name: '关于 NetNexus', exact: true });
    await expect(about).toBeVisible();
    await expect(about).toContainText(currentVersion);
    await about.getByRole('button', { name: '查看更新日志', exact: true }).click();
    return about;
}

async function expectCurrentReleaseContent(changelog) {
    await expect(changelog).toContainText(`v${currentVersion}`);
    await expect(changelog.locator('.changelog-summary')).toHaveText(currentRelease.summary);
    const moduleTitles = currentRelease.sections.map(section => section.title);
    const headings = changelog.locator('.changelog-section h3');
    await expect(headings).toHaveText(moduleTitles);
    for (const title of moduleTitles) {
        await expect(changelog.getByRole('heading', { name: title, exact: true })).toBeVisible();
    }
    const sections = await changelog.locator('.changelog-section').evaluateAll(elements =>
        elements.map(section => ({
            title: section.querySelector('h3').textContent.trim(),
            items: Array.from(section.querySelectorAll('li')).map(item => item.textContent.trim())
        }))
    );
    expect(sections).toEqual(currentRelease.sections);
}

async function expectCompactTypography(changelog) {
    const content = changelog.locator('.changelog-content');
    await expect(content).toHaveCSS('font-size', '13px');
    await expect(changelog.locator('.changelog-version strong')).toHaveCSS('font-size', '14px');
    // The hint points to desktop update settings and is omitted in server mode.
    await expect(changelog.locator('.changelog-hint')).toHaveCount(0);
    const headings = changelog.locator('.changelog-section h3');
    for (let index = 0; index < (await headings.count()); index += 1) {
        await expect(headings.nth(index)).toHaveCSS('font-size', '13px');
        await expect(headings.nth(index)).toHaveCSS('font-weight', '600');
    }
    const bodyTypography = await content.evaluate(element => {
        const style = getComputedStyle(element);
        return {
            lineHeightRatio: parseFloat(style.lineHeight) / parseFloat(style.fontSize),
            itemFontSizes: Array.from(element.querySelectorAll('li')).map(item => getComputedStyle(item).fontSize)
        };
    });
    expect(bodyTypography.lineHeightRatio).toBeCloseTo(1.55, 2);
    expect(new Set(bodyTypography.itemFontSizes)).toEqual(new Set(['13px']));
}

test.describe('Release changelog', () => {
    test('displays the Rust release and returns to About on dismissal', async ({ page, app }) => {
        const about = await openAbout(page, app);
        const changelog = page.getByRole('dialog', { name: '更新日志', exact: true });
        await expect(changelog).toBeVisible();
        await expectCurrentReleaseContent(changelog);
        await expectCompactTypography(changelog);
        await page.screenshot({ path: test.info().outputPath('changelog.png'), animations: 'disabled' });
        await changelog.getByRole('button', { name: '知道了', exact: true }).click();
        await expect(changelog).toBeHidden();
        const reopen = about.getByRole('button', { name: '查看更新日志', exact: true });
        for (const action of ['close', 'escape']) {
            await expect(about).toBeVisible();
            await reopen.click();
            await expect(changelog).toBeVisible();
            await expect(changelog).toContainText(`v${currentVersion}`);
            if (action === 'close') await changelog.getByRole('button', { name: '关闭', exact: true }).click();
            else await page.keyboard.press('Escape');
            await expect(changelog).toBeHidden();
            await expect(about).toBeVisible();
            await expect(reopen).toBeVisible();
        }
        await page.reload();
        await expect(page.getByText('报文解析器', { exact: true })).toBeVisible();
        await expect(changelog).toBeHidden();
    });

    test('fits a narrow viewport in the dark theme', async ({ page, app }) => {
        await page.setViewportSize({ width: 520, height: 640 });
        await app.api('preferences', 'PUT', { theme: 'dark' });
        await page.reload();
        await openAbout(page, app);

        const changelog = page.getByRole('dialog', { name: '更新日志', exact: true });
        await expect(changelog).toBeVisible();
        await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
        await expectCurrentReleaseContent(changelog);
        await expectCompactTypography(changelog);
        const geometry = await changelog.evaluate(dialog => {
            const box = dialog.getBoundingClientRect();
            return {
                left: box.left,
                right: box.right,
                top: box.top,
                bottom: box.bottom,
                viewportWidth: window.innerWidth,
                viewportHeight: window.innerHeight,
                horizontalOverflow: dialog.scrollWidth - dialog.clientWidth
            };
        });

        expect(geometry.left).toBeGreaterThanOrEqual(0);
        expect(geometry.right).toBeLessThanOrEqual(geometry.viewportWidth);
        expect(geometry.top).toBeGreaterThanOrEqual(0);
        expect(geometry.bottom).toBeLessThanOrEqual(geometry.viewportHeight);
        expect(geometry.horizontalOverflow).toBeLessThanOrEqual(1);
        await page.screenshot({ path: test.info().outputPath('changelog-dark.png'), animations: 'disabled' });
        await changelog.getByRole('button', { name: '知道了', exact: true }).click();
        await expect(changelog).toBeHidden();
    });
});
