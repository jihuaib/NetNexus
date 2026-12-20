// Real monitor windows and Rust lab feeds. Each test owns an isolated collector.
const { test, expect, toggle, port, host, stop, lab } = require('./server');

const target = 'monitor-alpha';
const views = [
    { id: 'session', label: 'BGP 会话', owner: 'session', purge: 'peer', endpoint: 'sessions' },
    { id: 'loc-rib', label: 'Loc-RIB', owner: 'loc-rib-instance', purge: 'loc-rib', endpoint: 'instances' }
];

async function start(page) {
    const n = await port();
    await page.getByTestId('bmp-port-input').fill(String(n));
    await toggle(page, 'bmp', true);
    return n;
}

function feed(app, n, name = target, routes = 12, local = 12, batch = 7) {
    return app.peer(
        'bmp:scale',
        '--host',
        host,
        '--port',
        n,
        '--peers',
        1,
        '--routes',
        routes,
        '--loc-rib-routes',
        local,
        '--families',
        'ipv4-unicast',
        '--batch',
        batch,
        '--sys-name',
        name
    );
}

const row = (page, name = target) => page.getByTestId('bmp-client-table').getByRole('row').filter({ hasText: name });

async function monitor(page) {
    const opened = page.waitForEvent('popup');
    await row(page).getByTestId('bmp-client-monitor-button').click();
    const win = await opened;
    await expect(win.getByTestId('bmp-client-monitor-shell')).toBeVisible();
    return win;
}

async function select(win, view) {
    await win.getByRole('tab', { name: view.label, exact: true }).click();
    const panel = win.getByTestId('bmp-' + view.id + '-page');
    await expect(panel).toBeVisible();
    return panel;
}

async function waitForRoutes(app, name, count) {
    const clients = await app.api('bmp/clients');
    const client = clients.find(item => item.sysName === name);
    expect(client).toBeDefined();
    await expect
        .poll(async () => (await app.api('bmp/routes/query', 'POST', { sourceId: client.sourceId, pageSize: 1 })).total)
        .toBe(count);
    return client;
}

test.beforeEach(async ({ app }) => {
    await app.goto('bmp/bmp-config');
});

test('bmp-offline-page and bmp-stale-purge restore and clear one disconnected scope at a time', async ({
    app,
    page
}) => {
    const n = await start(page);
    const child = feed(app, n);
    await expect(row(page)).toContainText('在线');
    const client = await waitForRoutes(app, target, 24);
    await stop(child);
    await expect(row(page)).toContainText('已断开');
    const other = feed(app, n, 'monitor-beta', 3, 4);
    await expect(row(page, 'monitor-beta')).toContainText('在线');
    await waitForRoutes(app, 'monitor-beta', 7);
    const win = await monitor(page);
    for (const [i, view] of views.entries()) {
        const panel = await select(win, view);
        await expect(panel).toContainText('已断开');
        await expect(panel.getByTestId('bmp-' + view.id + '-route-table')).toContainText(
            i ? '10.0.12.0/24' : '10.0.0.0/24'
        );
        const stale = panel.locator('.route-toolbar-status .nn-tag').filter({ hasText: /^过期 / });
        await expect(stale).toHaveText('过期 12');
        const button = panel.getByTestId('bmp-' + view.purge + '-purge-stale');
        await expect(button).toBeEnabled();
        const result = win.waitForResponse(res => res.url().endsWith('/bmp/monitor/' + view.endpoint + '/stale'));
        await button.click();
        const response = await result;
        const request = response.request().postDataJSON();
        expect(request.client.persistentSourceId).toBe(client.sourceId);
        expect((request.session || request.instance).persistentScopeId).toMatch(/^[a-f0-9]{64}$/);
        expect((await response.json()).data.deleted).toBe(12);
        await expect(win.locator('.nn-toast').filter({ hasText: '已清理 12 条过期路由' }).last()).toBeVisible();
        await expect(stale).toHaveText('过期 0');
        await expect(button).toBeDisabled();
        await expect(button).toHaveText('清理过期');
        await waitForRoutes(app, target, i ? 0 : 12);
        await waitForRoutes(app, 'monitor-beta', 7);
    }
    await win.close();
    await stop(other);
    await toggle(page, 'bmp', false);
});

for (const [i, view] of views.entries()) {
    test(
        'bmp-route-detail-tooltip ' + view.id + ' restores focus without reopening the tooltip',
        async ({ app, page }) => {
            const n = await start(page);
            const child = feed(app, n, target, 1, 1);
            const win = await monitor(page);
            const panel = await select(win, view);
            const detail = panel.getByTestId('bmp-' + view.id + '-route-detail');
            await expect(detail).toBeVisible();
            if (i) await detail.focus();
            else await detail.hover();
            const tooltip = win.getByRole('tooltip');
            await expect(tooltip).toHaveText('查看路由详情');
            if (i) await detail.press('Enter');
            else await detail.click();
            const dialog = win.getByTestId('bmp-route-detail-modal');
            await expect(dialog).toBeVisible();
            await expect(dialog).toContainText('10.0.' + i + '.0');
            await expect(tooltip).toHaveCount(0);
            if (i) await win.keyboard.press('Escape');
            else await dialog.getByRole('button', { name: '关闭', exact: true }).click();
            await expect(dialog).toBeHidden();
            await expect(detail).toBeFocused();
            await expect(tooltip).toHaveCount(0);
            if (i) {
                await detail.press('Tab');
                await win.keyboard.press('Shift+Tab');
                await expect(detail).toBeFocused();
            } else {
                await win.mouse.move(0, 0);
                await detail.hover();
            }
            await expect(tooltip).toHaveText('查看路由详情');
            await win.close();
            await stop(child);
            await toggle(page, 'bmp', false);
        }
    );
}

for (const [i, view] of views.entries()) {
    test(
        'bmp-' + view.owner + '-detail-modal and bmp-route-detail-modal preserve page and refresh diagnostics',
        async ({ page, app }) => {
            const n = await start(page);
            const child = feed(app, n, target, 30, 30);
            await expect(row(page)).toContainText('在线');
            const client = await waitForRoutes(app, target, 60);
            const w = await monitor(page);
            const panel = await select(w, view);
            const table = panel.getByTestId('bmp-' + view.id + '-route-table');
            const second = table.getByRole('button', { name: '2', exact: true });
            await second.click();
            await expect(second).toHaveAttribute('aria-current', 'page');
            const prefix = i ? '10.0.55.0' : '10.0.25.0';
            await expect(table).toContainText(prefix);
            const key = 'bmp-' + view.owner + '-detail-';
            for (let open = 0; open < 2; open++) {
                const response = w.waitForResponse(r => r.url().endsWith('/bmp/monitor/' + view.endpoint));
                await panel.getByTestId(key + 'button').click();
                expect((await response).status()).toBe(200);
                const modal = w.getByTestId(key + 'modal');
                await expect(modal).toBeVisible();
                await expect(modal.getByTestId(key + 'overview')).toContainText('BMP 连接');
                await expect(modal.getByTestId(key + 'raw-json')).toHaveCount(0);
                const height = async () => Math.round((await modal.boundingBox()).height);
                const fixed = await height();
                for (const name of [/^RIB /, '能力协商', '高级诊断']) {
                    await modal.getByRole('tab', { name }).click();
                    await expect.poll(height).toBe(fixed);
                }
                const raw = modal.getByTestId(key + 'raw-json');
                await expect(raw).toContainText(client.sourceId);
                await expect(raw).toContainText(client.connectionId);
                await w.keyboard.press('Escape');
                await expect(modal).toBeHidden();
                await expect(second).toHaveAttribute('aria-current', 'page');
            }
            for (let open = 0; open < 2; open++) {
                const response = w.waitForResponse(r => r.url().endsWith('/bmp/monitor/' + view.endpoint + '/detail'));
                await table
                    .getByTestId('bmp-' + view.id + '-route-detail')
                    .first()
                    .click();
                const body = await (await response).json();
                expect(body.data.ip).toBe(prefix);
                const modal = w.getByTestId('bmp-route-detail-modal');
                await expect(modal.getByTestId('bmp-route-detail-overview')).toBeVisible();
                const raw = modal.getByTestId('bmp-route-detail-raw-json');
                await expect(raw).toHaveCount(0);
                await modal.getByRole('tab', { name: 'BGP 属性' }).click();
                await expect(modal.getByTestId('bmp-route-detail-attributes')).toContainText(
                    i ? '65000 → 65100' : '64512 → 65100 → 65200'
                );
                await modal.getByRole('tab', { name: 'NLRI / TLV' }).click();
                await expect(modal.getByTestId('bmp-route-detail-nlri')).toContainText(prefix);
                await modal.getByRole('tab', { name: '原始数据' }).click();
                await expect(raw).toContainText('persistentRouteId');
                await expect(raw).toContainText(body.data.routeKey);
                await w.keyboard.press('Escape');
                await expect(second).toHaveAttribute('aria-current', 'page');
            }
            await w.close();
            await stop(child);
            await toggle(page, 'bmp', false);
        }
    );
}

test('bmp-statistics-page preserves both report types and excludes another source', async ({ app, page }) => {
    const n = await start(page);
    const a = feed(app, n, target, 42, 21);
    const w = await monitor(page);
    const b = feed(app, n, 'monitor-beta', 888, 999);
    await expect(row(page, 'monitor-beta')).toContainText('在线');
    for (const [i, view] of views.entries()) {
        await w.getByRole('tab', { name: i ? 'Loc-RIB 统计' : '会话统计', exact: true }).click();
        const panel = w.getByTestId('bmp-' + view.id + '-statistics-page');
        const value = i ? 21 : 42;
        await expect(panel.getByRole('row').filter({ hasText: '每 AFI/SAFI' })).toContainText(String(value));
        await panel.getByRole('button', { name: '详情', exact: true }).click();
        const dialog = w.locator('[data-testid="bmp-statistics-detail-modal"]:visible');
        await expect(dialog.getByTestId('bmp-statistics-detail-overview')).toContainText('BMP 连接');
        await dialog.getByRole('tab', { name: '统计明细' }).click();
        await expect(dialog.getByTestId('bmp-statistics-detail-table')).toContainText('IPv4 UNC (1/1)');
        await dialog.getByRole('tab', { name: '原始数据' }).click();
        const raw = dialog.getByTestId('bmp-statistics-detail-advanced').locator('.nn-json-viewer-content');
        await expect(raw).toBeVisible();
        const data = JSON.parse(await raw.textContent());
        expect(data.statistics.map(stat => stat.value)).toEqual([value, value]);
        expect(data.client.sysName).toBe(target);
        await w.keyboard.press('Escape');
        await expect(dialog).toBeHidden();
    }
    await w.close();
    await stop(a);
    await stop(b);
    await toggle(page, 'bmp', false);
});

// Hold complete frames from the real Rust generator until the browser observes
// a commit. The collector sees the generator's exact byte stream over TCP.
const net = require('node:net');
const { once } = require('node:events');

async function generatedFrames(peerCount, localCount, batch) {
    const capture = net.createServer();
    let sender;
    try {
        capture.listen(0, host);
        await once(capture, 'listening');
        const input = once(capture, 'connection', { signal: AbortSignal.timeout(10000) }).then(async ([socket]) => {
            sender = socket;
            const chunks = [];
            for await (const chunk of socket) chunks.push(chunk);
            return Buffer.concat(chunks);
        });
        const [wire] = await Promise.all([
            input,
            lab(
                'bmp:scale',
                '--host',
                host,
                '--port',
                capture.address().port,
                '--peers',
                1,
                '--routes',
                peerCount,
                '--loc-rib-routes',
                localCount,
                '--families',
                'ipv4-unicast',
                '--batch',
                batch,
                '--sys-name',
                target,
                '--once'
            )
        ]);
        const frames = [];
        for (let pos = 0; pos < wire.length; ) {
            const len = wire.readUInt32BE(pos + 1);
            expect(len).toBeGreaterThanOrEqual(6);
            expect(pos + len).toBeLessThanOrEqual(wire.length);
            frames.push(wire.subarray(pos, pos + len));
            pos += len;
        }
        return frames;
    } finally {
        sender?.destroy();
        capture.close();
    }
}

for (const [i, view] of views.entries()) {
    test('bmp-route-refresh ' + view.id + ' updates 70233 to 100000 on the active page', async ({ page, app }) => {
        const n = await start(page);
        const initial = 70233;
        const final = 100000;
        const packets = await generatedFrames(i ? 0 : final, i ? final : 0, initial);
        // The generator splits a 70,233-prefix batch across several legal
        // UPDATEs. Locate the boundary by the count from an initial-only feed.
        const sample = await generatedFrames(i ? 0 : initial, i ? initial : 0, initial);
        const kind = i ? 3 : 0;
        const routeFrames = list => list.filter(b => b[5] === 0 && b[6] === kind);
        const announcements = routeFrames(sample).length - 1; // Last frame is EOR.
        const boundary = packets.indexOf(routeFrames(packets)[announcements]);
        expect(boundary).toBeGreaterThan(0);
        const socket = net.createConnection(n, host);
        try {
            await once(socket, 'connect');
            socket.write(Buffer.concat(packets.slice(0, boundary)));
            await expect(row(page)).toContainText('在线');
            await waitForRoutes(app, target, initial);
            const w = await monitor(page);
            const panel = await select(w, view);
            const tag = panel.locator('.route-toolbar-status .nn-tag').filter({ hasText: /^当前 / });
            const total = panel.locator('.route-table .nn-pagination-total');
            await expect(tag).toHaveText('当前 70233');
            await expect(total).toHaveText('共 70233 条，每页 25 条');
            const url = w.url();
            const other = feed(app, n, 'monitor-beta', 4, 7);
            await expect(row(page, 'monitor-beta')).toContainText('在线');
            await waitForRoutes(app, 'monitor-beta', 11);
            await expect(tag).toHaveText('当前 70233');
            socket.write(Buffer.concat(packets.slice(boundary)));
            await expect(tag).toHaveText('当前 100000');
            await expect(total).toHaveText('共 100000 条，每页 25 条');
            expect(w.url()).toBe(url);
            await waitForRoutes(app, target, final);
            // Send only the new prefix following EOR, without rebuilding the session.
            const extension = await generatedFrames(i ? 0 : final + 1, i ? final + 1 : 0, final);
            socket.write(routeFrames(extension).at(-2));
            await expect(tag).toHaveText('当前 100001');
            await expect(total).toHaveText('共 100001 条，每页 25 条');
            expect(w.url()).toBe(url);
            await waitForRoutes(app, target, final + 1);
            await stop(other);
            await w.close();
        } finally {
            socket.destroy();
        }
        await toggle(page, 'bmp', false);
    });
}

test('bmp-incremental-page keeps page two while peer and Loc-RIB updates arrive and isolates foreign feeds', async ({
    page,
    app
}) => {
    const n = await start(page);
    const packets = await generatedFrames(61, 61, 30);
    const socket = net.createConnection(n, host);
    let cursor = 0;
    try {
        await once(socket, 'connect');
        socket.write(packets[cursor++]);
        await expect(row(page)).toContainText('在线');
        const w = await monitor(page);
        for (const [i, view] of views.entries()) {
            const kind = i ? 3 : 0;
            const announcements = packets.filter(frame => frame[5] === 0 && frame[6] === kind);
            const middle = packets.indexOf(announcements[1]);
            const end = packets.indexOf(announcements.at(-1)) + 2;
            socket.write(Buffer.concat(packets.slice(cursor, middle)));
            const panel = await select(w, view);
            const table = panel.getByTestId('bmp-' + view.id + '-route-table');
            const second = table.getByRole('button', { name: '2', exact: true });
            await second.click();
            await expect(second).toHaveAttribute('aria-current', 'page');
            const routes = table.getByTestId('bmp-' + view.id + '-route-detail');
            await expect(routes).toHaveCount(5);
            const foreign = feed(app, n, 'foreign-' + i, 6, 3);
            await expect(row(page, 'foreign-' + i)).toContainText('在线');
            await waitForRoutes(app, 'foreign-' + i, 9);
            await expect(routes).toHaveCount(5);
            socket.write(Buffer.concat(packets.slice(middle, end)));
            cursor = end;
            await expect(routes).toHaveCount(25);
            await expect(table).toContainText('共 61 条，每页 25 条');
            await expect(second).toHaveAttribute('aria-current', 'page');
            await stop(foreign);
        }
        await w.close();
    } finally {
        socket.destroy();
    }
    await toggle(page, 'bmp', false);
});

test('bmp-offline-page distinguishes a client without sessions from a missing client', async ({ app, page }) => {
    const n = await start(page);
    const other = feed(app, n, 'monitor-beta', 3, 4);
    await expect(row(page, 'monitor-beta')).toContainText('在线');
    await waitForRoutes(app, 'monitor-beta', 7);
    const frames = await generatedFrames(1, 1, 1);
    const socket = net.createConnection(n, host);
    try {
        await once(socket, 'connect');
        socket.write(frames[0]);
        await expect(row(page)).toContainText('在线');
        const client = await waitForRoutes(app, target, 0);
        socket.end();
        await expect(row(page)).toContainText('已断开');
        for (const [i, view] of views.entries()) {
            const path = source =>
                'monitor/bmp-client?clientKey=' + encodeURIComponent('source:' + source) + '&view=' + view.id;
            const panel = page.getByTestId('bmp-' + view.id + '-page');
            await app.goto(path(client.sourceId));
            await expect(
                panel.getByText(i ? '当前 Client 暂无 Loc-RIB 数据' : '当前 Client 暂无会话数据')
            ).toBeVisible();
            await expect(page).toHaveTitle(view.label + ' · ' + target + ' · ' + host);
            await expect(panel.locator('.client-tabs')).toHaveCount(0);
            await app.goto(path('missing-source'));
            await expect(panel.getByText('未找到指定 Client')).toBeVisible();
            await expect(page).toHaveTitle(view.label);
        }
        await app.goto('bmp/bmp-config');
        await stop(other);
    } finally {
        socket.destroy();
    }
    await toggle(page, 'bmp', false);
});
