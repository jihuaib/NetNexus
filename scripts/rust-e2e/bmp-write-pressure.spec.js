const { createInterface } = require('node:readline');
const { test, expect, toggle, port, host, stop } = require('./server');

const budget = 2500;
const routeCount = 8000;
const tabs = [
    ['路由矩阵', 'route-assurance', 'bmp-route-assurance-page'],
    ['路由追踪', 'route-lens', 'bmp-route-lens-page'],
    ['BMP配置', 'bmp-config', 'bmp-config-page']
];

test('bmp-write-pressure keeps tabs and the renderer responsive during continuous database commits', async ({
    app,
    page
}) => {
    const n = await port();
    await app.goto('bmp/bmp-config');
    await page.getByTestId('bmp-port-input').fill(String(n));
    await toggle(page, 'bmp', true);
    const baseline = app.peer(
        'bmp:scale',
        '--host',
        host,
        '--port',
        n,
        '--peers',
        1,
        '--routes',
        26,
        '--loc-rib-routes',
        0,
        '--families',
        'ipv4-unicast'
    );
    const committed = async () => (await app.api('bmp/routes/query', 'POST', { pageSize: 1 })).total;
    await expect.poll(committed).toBe(26);
    const heartbeat = await page.evaluateHandle(() => {
        const stats = { ticks: 0, maxDelayMs: 0, last: performance.now() };
        stats.timer = setInterval(() => {
            const now = performance.now();
            stats.maxDelayMs = Math.max(stats.maxDelayMs, now - stats.last - 50);
            stats.last = now;
            stats.ticks++;
        }, 50);
        return stats;
    });
    const ticks = () => heartbeat.evaluate(stats => stats.ticks);
    const child = app.peer('bmp', '--host', host, '--port', n, '--routes', routeCount, '--interval', 1);
    let sent = 0;
    const output = createInterface({ input: child.stdout });
    output.on('line', line => {
        const match = line.match(/^sent ipv4-route-(\d+) /);
        if (match) sent = Number(match[1]);
    });
    try {
        await expect.poll(() => sent, { timeout: 5000 }).toBeGreaterThanOrEqual(200);
        const start = sent;
        const stored = await committed();
        const nav = page.locator('.fixed-tabs > .nn-tabs > .nn-tabs-nav').first();
        // Keep switching for at least 20 heartbeat ticks even on fast renderers.
        for (let round = 0; round < 4; round++) {
            for (const [name, route, testId] of tabs) {
                expect(sent).toBeLessThan(routeCount);
                expect(child.exitCode).toBeNull();
                const before = await ticks();
                const tab = nav.getByRole('tab', { name, exact: true });
                const time = Date.now();
                await tab.click({ timeout: budget });
                await expect(page.getByTestId(testId)).toBeVisible({ timeout: budget });
                await expect(tab).toHaveAttribute('aria-selected', 'true', { timeout: budget });
                expect(new URL(page.url()).hash).toBe('#/bmp/' + route);
                expect(Date.now() - time).toBeLessThanOrEqual(budget);
                await expect.poll(ticks, { timeout: 750, intervals: [50] }).toBeGreaterThanOrEqual(before + 2);
            }
        }
        expect(sent).toBeGreaterThan(start + 200);
        expect(sent).toBeLessThan(routeCount);
        expect(await committed()).toBeGreaterThan(stored + 200);
        expect(await ticks()).toBeGreaterThan(20);
        expect(await heartbeat.evaluate(stats => stats.maxDelayMs)).toBeLessThan(1500);
    } finally {
        await heartbeat.evaluate(stats => clearInterval(stats.timer));
        await heartbeat.dispose();
        output.close();
        await stop(child);
        await stop(baseline);
        await toggle(page, 'bmp', false);
    }
});
