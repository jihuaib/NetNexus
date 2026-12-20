const { test, expect, port, field, host, toggle, lab, events } = require('./server');
const fs = require('node:fs/promises');
const path = require('node:path');
const net = require('node:net');
const dgram = require('node:dgram');
const { once } = require('node:events');

test('ftp  登录状态、密码掩码、退出和错误密码', async ({ page, app }) => {
    const n = await port();
    const root = (await app.api('status')).transferRoot;
    await app.goto('ftp/ftp-config');
    await expect(page.getByText('FTP服务器配置')).toBeVisible();
    const password = 'local-ftptest';
    for (const [i, v] of [n, root, 'e2e-user', password].entries()) await field(page, i, v);
    await toggle(page, 'ftp', true);
    const client = net.createConnection(n, host);
    try {
        const reply = async (pattern, cmd) => {
            const received = once(client, 'data');
            if (cmd) client.write(cmd + '\r\n');
            expect(String((await received)[0])).toMatch(pattern);
        };
        await reply(/^220 /);
        await reply(/^331 /, 'USER e2e-user');
        await reply(/^230 /, 'PASS ' + password);
        const row = page.getByRole('row').filter({ hasText: host });
        await expect(row).toContainText('e2e-user');
        await expect(row).toContainText('已登录');
        await reply(/^221 /, 'QUIT');
        await expect(row).toHaveCount(0);
    } finally {
        client.destroy();
    }
    const args = ['ftp', '--host', host, '--port', n, '--username', 'e2e-user', '--password'];
    const log = await lab(...args, password);
    expect(log).not.toContain(password);
    expect(events(log)).toEqual(
        expect.arrayContaining([
            expect.objectContaining({ command: 'PASS ***' }),
            expect.objectContaining({ event: 'authenticated', username: 'e2e-user' })
        ])
    );
    await expect(lab(...args, 'incorrect')).rejects.toMatchObject({ code: 1 });
    await toggle(page, 'ftp', false);
});

test('tftp  传输日志、端口协商、空文件和跨块读写', async ({ page, app }) => {
    const n = await port(true);
    const root = (await app.api('status')).transferRoot;
    expect((await fs.realpath(root)).startsWith((await fs.realpath(app.dir)) + path.sep)).toBeTruthy();
    await app.goto('tftp/tftp-config');
    await expect(page.getByText('TFTP服务器配置')).toBeVisible();
    await field(page, 0, n);
    await field(page, 1, root);
    await toggle(page, 'tftp', true);
    const name = 'netnexus-e2e.txt';
    const args = ['tftp', '--host', host, '--port', n, '--filename', name];
    const content = 'NetNexus 传输 demo';
    await lab(...args, '--mode', 'write', '--content', content);
    expect(await fs.readFile(path.join(root, name), 'utf8')).toBe(content);
    await expect(page.getByText('运行中', { exact: true })).toBeVisible();
    await expect(page.getByText(/127\.0\.0\.1:/u).first()).toBeVisible();
    await app.goto('tftp/tftp-transfer-log');
    await expect(page.getByText('TFTP传输日志')).toBeVisible();
    await expect(page.getByText(name).first()).toBeVisible();
    await expect(page.getByText('已完成').first()).toBeVisible();
    for (const length of [0, 512, 1100]) {
        const bytes = 'x'.repeat(length);
        await fs.writeFile(path.join(root, name), bytes);
        const data = events(await lab(...args, '--mode', 'read')).filter(e => e.event === 'received-data');
        expect(data.map(e => e.content).join('')).toBe(bytes);
    }
    await app.goto('tftp/tftp-config');
    await toggle(page, 'tftp', false);
});

test('syslog  旧路由跳转、独立监听窗口和真实消息', async ({ page, app }) => {
    const n = await port(true);
    await app.goto('syslog/syslog-message-log');
    await expect(page).toHaveURL(/#\/syslog\/syslog-config$/);
    await expect(page.getByText('Syslog服务器配置')).toBeVisible();
    await expect(page.getByRole('tab', { name: '消息日志' })).toHaveCount(0);
    await expect(page.getByTestId('clear-syslog-message-history')).toHaveCount(0);
    await field(page, 0, n);
    await toggle(page, 'syslog', true);
    const opened = page.waitForEvent('popup');
    await page.getByTestId('open-syslog-monitor-window').click();
    const monitor = await opened;
    await expect(monitor.getByTestId('syslog-monitor-shell')).toBeVisible();
    await expect(monitor.getByTestId('connection-status')).toHaveText('实时连接正常');
    const socket = dgram.createSocket('udp4');
    try {
        socket.send('<13>May 30 10:00:00 host test: netnexus test syslog message', n, host);
        await expect(monitor.getByText('netnexus test syslog message')).toBeVisible();
    } finally {
        socket.close();
    }
    await expect(monitor.locator('.monitor-window-header,.sider')).toHaveCount(0);
    await expect(monitor.getByText('独立监控窗口')).toHaveCount(0);
    await expect(monitor.getByRole('tab', { name: 'Syslog配置' })).toHaveCount(0);
    await expect(monitor.getByRole('button', { name: '清空历史' })).toBeVisible();
    await expect(monitor.getByTestId('open-syslog-monitor-window')).toHaveCount(0);
    await expect(monitor.getByRole('button', { name: '刷新' })).toBeVisible();
    await monitor.close();
    expect((await app.api('syslog/runtime')).running).toBe(true);
    await toggle(page, 'syslog', false);
});

test('ntp  服务时间和请求日志', async ({ page, app }) => {
    const n = await port(true);
    await app.goto('ntp/ntp-config');
    await expect(page.getByText('NTP服务器配置')).toBeVisible();
    await field(page, 0, n);
    await toggle(page, 'ntp', true);
    const log = await lab('ntp', '--server', host, '--port', n);
    expect(log).toContain('响应成功');
    expect(log).toContain('stratum 8');
    await app.goto('ntp/ntp-request-log');
    await expect(page.getByText('NTP请求日志')).toBeVisible();
    await expect(page.getByRole('row').filter({ hasText: host }).first()).toBeVisible();
    await app.goto('ntp/ntp-config');
    await toggle(page, 'ntp', false);
});

test('dhcp  双栈分配并在租约列表显示实际地址', async ({ page, app }) => {
    const n = await port(true),
        n6 = await port(true);
    await app.goto('dhcp/dhcp-config');
    await expect(page.getByText('DHCP服务器配置')).toBeVisible();
    await field(page, 0, '192.168.1.1');
    await field(page, 1, n);
    await field(page, 11, n6);
    await toggle(page, 'dhcp', true);
    const out = await lab('dhcp', '--server', host, '--port', n, '--count', 2);
    expect(out).toContain('192.168.1.101');
    const v6 = await lab('dhcp', '--v6', '--server6', '::1', '--port6', n6);
    const lease = v6.match(/租约成功！IP = ([a-f0-9:]+)/i);
    expect(lease).not.toBeNull();
    expect(new URL('http://[' + lease[1] + ']/').hostname).toBe('[2001:db8::100]');
    await app.goto('dhcp/dhcp-lease');
    await expect(page.getByText('租约列表').first()).toBeVisible();
    await expect(page.getByText('192.168.1.101', { exact: true }).first()).toBeVisible();
    await app.goto('dhcp/dhcp-config');
    await toggle(page, 'dhcp', false);
});

test('hwtacacs  启停、刷新、登录成功和拒绝', async ({ page, app }) => {
    const n = await port();
    await app.goto('hwtacacs');
    await expect(page).toHaveURL(/#\/hwtacacs\/hwtacacs-config$/);
    await expect(page.getByText('HWTACACS+服务器配置')).toBeVisible();
    await expect(page.getByRole('tab')).toHaveText(['HWTACACS+配置', '请求日志', '计费会话']);
    await field(page, 0, n);
    await toggle(page, 'hwtacacs', true);
    const args = ['hwtacacs', '--host', host, '--port', n];
    expect(await lab(...args)).toContain('Authentication result: PASS');
    await expect(lab(...args, '--password', 'incorrect')).rejects.toMatchObject({ code: 1 });
    await page.reload();
    await expect(page.locator('.status-card')).toContainText('运行中');
    await expect(page.locator('.status-card')).toContainText(String(n));
    await expect(page.getByRole('button', { name: '启动服务器' })).toBeDisabled();
    expect((await app.api('hwtacacs/config')).config).not.toHaveProperty('runtimeStatus');
    await app.goto('hwtacacs/hwtacacs-request-log');
    await expect(page.getByRole('row').filter({ hasText: 'demo' }).first()).toBeVisible();
    await expect(page.locator('body')).not.toContainText('incorrect');
    await app.goto('hwtacacs/hwtacacs-config');
    await toggle(page, 'hwtacacs', false);
    await expect(page.locator('.status-card')).toContainText('已停止');
});

test('radius  认证、计费和断开请求的响应校验', async ({ page, app }) => {
    const ports = await Promise.all([port(true), port(true), port(true)]);
    await app.goto('radius');
    await expect(page.getByText('RADIUS服务器配置')).toBeVisible();
    for (const [i, n] of ports.entries()) await field(page, i, n);
    await toggle(page, 'radius', true);
    const out = events(
        await lab(
            'radius',
            '--host',
            host,
            '--auth-port',
            ports[0],
            '--accounting-port',
            ports[1],
            '--coa-port',
            ports[2],
            '--interval',
            0,
            '--disconnect'
        )
    );
    const responses = out.filter(e => e.event === 'received-response');
    expect(responses.length).toBeGreaterThanOrEqual(4);
    expect(responses.every(e => e.authenticatorValid)).toBeTruthy();
    await app.goto('radius/radius-request-log');
    await expect(page.getByRole('row').filter({ hasText: 'demo' }).first()).toBeVisible();
    await app.goto('radius/radius-config');
    await toggle(page, 'radius', false);
});
