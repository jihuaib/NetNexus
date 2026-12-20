const net = require('node:net');
const { once } = require('node:events');
const { SYSLOG_SUB_EVT_TYPES } = require('../../electron/const/syslogConst');
const { test, expect, host, port, toggle } = require('./server');

// test/ci/syslog_tcp_lifecycle.js at the HTTP, WebSocket and shared-view boundaries.
test('Syslog TCP close flushes the pending message and stop clears clients and history', async ({ app, page }) => {
    const n = await port();
    await app.config('syslog', { port: n, enableTcp: true, enableUdp: false, maxMessageLength: 2048 });
    const events = [];
    page.on('websocket', socket =>
        socket.on('framereceived', ({ payload }) => {
            const frame = JSON.parse(payload);
            if (frame.type === 'syslog:event') events.push(frame);
        })
    );
    await page.reload();
    await expect(page.getByTestId('connection-status')).toHaveText('实时连接正常');
    await app.goto('syslog/syslog-config');
    await expect(page.getByText('Syslog服务器配置')).toBeVisible();
    await toggle(page, 'syslog', true);
    const messages = () => app.api('syslog/messages?page=1&pageSize=10');
    const first = net.createConnection(n, host);
    let second;
    try {
        await once(first, 'connect');
        first.resume();
        const flushed = once(first, 'close');
        first.end('<13>Jun 13 08:00:01 host app: pending');
        await flushed;
        await expect.poll(async () => (await messages()).total).toBe(1);
        expect((await messages()).list[0]).toMatchObject({ transport: 'TCP', summary: 'pending' });
        second = net.createConnection(n, host);
        await once(second, 'connect');
        second.resume();
        const closed = once(second, 'close');
        second.write('old message\n');
        await expect.poll(async () => (await messages()).total).toBe(2);
        await toggle(page, 'syslog', false);
        await closed;
        expect(second.destroyed).toBe(true);
        expect((await messages()).total).toBe(0);
        await expect
            .poll(() => events)
            .toContainEqual(
                expect.objectContaining({
                    type: 'syslog:event',
                    data: expect.objectContaining({
                        status: 'success',
                        data: expect.objectContaining({
                            type: SYSLOG_SUB_EVT_TYPES.SERVER_STATUS,
                            data: expect.objectContaining({ status: 'stopped', messageCount: 0, port: n })
                        })
                    })
                })
            );
        await expect(page.getByText('Syslog服务器已停止', { exact: true })).toBeVisible({ timeout: 3000 });
    } finally {
        first.destroy();
        second?.destroy();
    }
});
