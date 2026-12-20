const { test, expect } = require('./server');
const { startBgp, waitForRoutes } = require('./bgp');
async function fileDialog(page, app, buffer) {
    await app.goto('bgp/route-ipv4');
    await expect(page.getByTestId('bgp-generate-ipv4-routes-button')).toBeEnabled();
    await page.getByRole('button', { name: '从 RouteViews 导入', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: '导入 BGP MRT 路由文件' });
    await dialog.getByText('自定义文件', { exact: true }).click();
    const choose = page.waitForEvent('filechooser');
    await dialog.getByText('选择本地 MRT 文件', { exact: true }).click();
    await (await choose).setFiles({ name: 'exported-add-path.mrt', mimeType: 'application/octet-stream', buffer });
    await dialog.getByRole('button', { name: '开始导入', exact: true }).click();
    return dialog;
}
test('imports two ADD-PATH routes, updates one existing route and refreshes details', async ({ page, app }) => {
    await startBgp(app, [1]);
    const prefix = '192.0.2.0/24';
    const insert = data => app.api('bgp/routes/Ipv4/announce', 'POST', data);
    await insert({
        routes: [
            { prefix, pathId: 0, med: 11 },
            { prefix, pathId: 7, med: 12 }
        ]
    });
    const file = await app.api('bgp/mrt/export', 'POST', { addressFamily: 1 });
    await app.api('bgp/routes/clear', 'POST', { addressFamily: 1 });
    await insert({ prefix, pathId: 0, med: 99 });
    await page.setViewportSize({ width: 984, height: 689 });
    const reply = page.waitForResponse(r => r.url().endsWith('/bgp/mrt/import'));
    const dialog = await fileDialog(page, app, Buffer.from(file.base64, 'base64'));
    expect((await (await reply).json()).data).toMatchObject({ imported: 2, added: 1, updated: 1 });
    await expect(dialog).toBeHidden();
    await expect(page.locator('.nn-toast-success')).toContainText('MRT 导入完成');
    const table = page.getByTestId('bgp-ipv4-route-table');
    await expect(table).toContainText('共 2 条');
    const snapshot = await waitForRoutes(app, 1, 2);
    expect(snapshot.list.map(r => [r.pathId, r.med])).toEqual([
        [0, 11],
        [7, 12]
    ]);
    for (const [i, id] of [0, 7].entries()) {
        const row = table.locator('.nn-table-row').nth(i);
        await row.getByRole('button', { name: '详情', exact: true }).click();
        const detail = page.getByRole('dialog', { name: 'BGP路由详情' });
        await expect(detail.getByTestId('bgp-route-detail-prefix')).toHaveText(prefix);
        await expect(
            detail
                .getByTestId('bgp-route-detail-attributes')
                .getByText('Path ID', { exact: true })
                .locator('..')
                .locator('dd')
        ).toHaveText(String(id));
        await page.keyboard.press('Escape');
    }
});
test('malformed MRT keeps the selected file and dialog open without writing routes', async ({ page, app }) => {
    await startBgp(app, [1]);
    const dialog = await fileDialog(page, app, Buffer.from('not-an-mrt'));
    await expect(page.locator('.nn-toast-error')).toBeVisible();
    await expect(dialog).toBeVisible();
    await expect(dialog).toContainText('exported-add-path.mrt');
    await expect(dialog.getByRole('button', { name: '开始导入', exact: true })).toBeEnabled();
    await waitForRoutes(app, 1, 0);
});
