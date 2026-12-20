const { test, expect } = require('./server');
const { startBgp } = require('./bgp');
const fs = require('node:fs/promises');

for (const [profile, addressFamily, method, prefix, subtype] of [
    ['ipv4', 1, 'Ipv4', '10.0.0.0/24', 8],
    ['ipv4-label', 12, 'Ipv4', '10.0.0.0/24', 12],
    ['ipv6', 2, 'Ipv6', '2001:db8::/64', 10]
]) {
    test(
        profile + ' exports all 60 routes beyond the displayed page as a browser MRT download',
        async ({ page, app }) => {
            await startBgp(app, [addressFamily]);
            const result = await app.api('bgp/routes/' + method + '/announce', 'POST', {
                addressFamily,
                prefix,
                count: 60,
                label: 16000
            });
            expect(result.added).toBe(60);
            await app.goto('bgp/route-' + profile);
            const control = id => page.getByTestId('bgp-' + profile + '-' + id);
            await expect(control('route-table')).toContainText('共 60 条');
            await expect(page.getByRole('button', { name: '详情', exact: true })).toHaveCount(25);
            const button = control('export-mrt-button');
            const download = page.waitForEvent('download');
            await button.click();
            const file = await download;
            const data = await fs.readFile(await file.path());
            const kinds = [];
            for (let offset = 0; offset < data.length; ) {
                expect(data.readUInt16BE(offset + 4)).toBe(13);
                kinds.push(data.readUInt16BE(offset + 6));
                offset += 12 + data.readUInt32BE(offset + 8);
                expect(offset).toBeLessThanOrEqual(data.length);
            }
            expect(kinds).toEqual([1, ...Array(60).fill(subtype)]);
            await expect(page.locator('.nn-toast-success')).toContainText(
                '已导出 60 条路由到 ' + file.suggestedFilename()
            );
            await expect(button).toBeEnabled();
            await app.api('bgp/routes/clear', 'POST', { addressFamily });
            await page.reload();
            await expect(control('route-table')).toContainText('暂无数据');
            await button.click();
            await expect(page.locator('.nn-toast-error')).toContainText('没有可导出的路由');
        }
    );
}

test('exports the selected label group snapshot and hides MRT for unsupported families', async ({ page, app }) => {
    await startBgp(app, [6, 7, 8, 9, 12]);
    const active = key => page.getByTestId('bgp-' + key + '-route-workspace').getAttribute('data-active-group-id');
    async function menu(key, id) {
        await page.getByTestId('bgp-' + key + '-tree-group-' + id).click({ button: 'right' });
        await expect(page.getByTestId('bgp-' + key + '-group-context-menu')).toBeVisible();
    }
    const label = id => page.getByTestId('bgp-ipv4-label-' + id);
    await app.goto('bgp/route-ipv4-label');
    await expect(label('generate-routes-button')).toBeEnabled();
    const id = await active('ipv4-label');
    await label('tree-nlri-' + id).click();
    await label('route-count-input').fill('7');
    await label('generate-routes-button').click();
    await expect(label('route-table')).toContainText('共 7 条');
    await label('route-prefix-input').fill('draft is not regenerated');
    await label('add-group-button').click();
    const other = await active('ipv4-label');
    expect(other).not.toBe(id);
    await menu('ipv4-label', other);
    await expect(label('export-group-button')).toHaveAttribute('aria-disabled', 'true');
    await page.keyboard.press('Escape');
    await menu('ipv4-label', id);
    await expect(label('group-context-menu').locator('.nn-context-menu-meta')).toHaveText('已生成 7 条');
    const download = page.waitForEvent('download');
    const request = page.waitForRequest(r => r.url().endsWith('/bgp/mrt/export'));
    await label('export-group-button').click();
    expect((await request).postDataJSON()).toEqual({ addressFamily: 12, groupId: id });
    expect((await download).suggestedFilename()).toContain('ipv4-label');
    await expect(page.locator('.nn-toast-success').filter({ hasText: '已导出 7 条路由' })).toBeVisible();
    for (const key of ['ipv4-qp', 'ipv6-qp', 'ipv4-mvpn', 'ipv6-mvpn']) {
        await app.goto('bgp/route-' + key);
        await expect(page.getByTestId('bgp-' + key + '-generate-routes-button')).toBeEnabled();
        await expect(page.getByTestId('bgp-' + key + '-export-mrt-button')).toHaveCount(0);
        await menu(key, await active(key));
        await expect(page.getByTestId('bgp-' + key + '-export-group-button')).toHaveCount(0);
        await page.keyboard.press('Escape');
    }
});
