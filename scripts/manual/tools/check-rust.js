// Run after building netnexus-server with the Rust UI. Linux needs iproute2 (ip and ss).
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const dgram = require('node:dgram');
const { once } = require('node:events');
const fs = require('node:fs/promises');
const http = require('node:http');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { createInterface } = require('node:readline');
const { chromium, expect } = require('@playwright/test');

const host = '127.0.0.1';
const executable = process.platform === 'win32' ? 'netnexus-server.exe' : 'netnexus-server';
const binary = process.env.NETNEXUS_SERVER_BIN || path.resolve(__dirname, '../../../rust/target/debug', executable);

async function originOf(child) {
    const lines = createInterface({ input: child.stdout });
    const [line] = await Promise.race([
        once(lines, 'line', { signal: AbortSignal.timeout(15000) }),
        once(child, 'exit').then(([code]) => {
            throw new Error('Server exited during startup with code ' + code);
        })
    ]);
    assert.match(line, /^Listening on http:\/\/127\.0\.0\.1:\d+$/);
    return line.slice('Listening on '.length);
}

async function verify(page, origin, code, { target, tcp, udp }) {
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    page.on('response', r => {
        if (r.status() >= 400) errors.push(r.status() + ' ' + r.url());
    });
    const id = name => page.getByTestId(name);
    const button = name => page.getByRole('button', { name, exact: true });
    const text = name => page.getByText(name, { exact: true }).first();
    async function action(control, resource, method = 'GET') {
        const url = origin + '/api/v2/tools/' + resource;
        const pending = page.waitForResponse(r => r.url() === url && r.request().method() === method);
        const [response] = await Promise.all([pending, control.click()]);
        const body = await response.json();
        assert.equal(body.status, 'success', resource + ' ' + body.msg);
        return body.data;
    }

    await page.goto(origin);
    await page.getByLabel('服务访问码').fill(code);
    await button('连接服务').click();
    await expect(id('connection-status')).toHaveText('实时连接正常');
    await text('工具').click();
    await id('string-template-input').fill('line{A} and {A}');
    await id('string-generate-button').click();
    await expect(id('string-result-textarea')).toHaveValue('line1 and 1\nline2 and 2');
    await id('string-history-button').click();
    await expect(id('string-history-modal')).toContainText('line{A} and {A}');
    await id('string-history-clear-button').click();
    await expect(id('string-history-clear-button')).toHaveCount(0);
    await id('string-history-close-button').click();

    await text('报文解析').click();
    const arp = 'ffffffffffff11223344556608060001080006040001112233445566c0000201000000000000c0000202';
    await page.locator('.packet-parser-page textarea').fill(arp.match(/../g).join(' '));
    await action(button('解析报文'), 'packets', 'POST');
    await expect(page.getByText('Ethernet II').first()).toBeVisible();
    await page.keyboard.press('Escape');

    // Check the local fixture. An isolated host need not have a default route, VLANs or physical adapters.
    const ports = await action(text('端口监听'), 'ports');
    assert.ok(ports.some(row => row.port === tcp.address().port && row.state === 'LISTENING'));
    await page.getByPlaceholder('搜索端口、地址、进程名或PID').fill(String(tcp.address().port));
    await expect(page.locator('.port-table')).toContainText('LISTENING');
    assert.ok(Array.isArray(await action(text('网络信息'), 'interfaces')));
    await expect(page.locator('.network-info-table').first()).toBeVisible();
    assert.ok(Array.isArray(await action(text('路由信息'), 'routes')));
    const vlans = await action(text('VLAN 子接口'), 'vlans');
    assert.ok(Array.isArray(vlans.interfaces) && Array.isArray(vlans.parents));
    await expect(page.locator('.vlan-table')).toBeVisible();

    await action(text('TCP-AO MAC'), 'tcp-ao/state');
    await page.getByPlaceholder('密钥仅用于本次计算').fill('example');
    const ip =
        '4500003c0000000040061234c0000201c000020200b301bb1234567800000000a002ffff12340000020405b41d100507' +
        'ab'.repeat(12);
    await page.getByPlaceholder('完整 IPv4 / IPv6 报文').fill(ip.match(/../g).join(' '));
    const saved = await action(button('计算 MAC'), 'tcp-ao/state', 'PUT');
    assert.equal(saved.config.formState.key, '');
    await expect(page.locator('.result-row > span').last()).toHaveText(/^[0-9A-F]{24}$/);
    await page.keyboard.press('Escape');

    await action(text('HTTP API测试'), 'http/connections');
    await button('新建').first().click();
    await page
        .getByPlaceholder('http://127.0.0.1:18080/api/v1/status')
        .fill(`http://${host}:${target.address().port}/`);
    await action(button('发送'), 'http/request', 'POST');
    await expect(page.locator('.response-panel textarea:visible').first()).toHaveValue(/local response/);
    await action(button('保存'), 'http/connections', 'PUT');

    for (const [protocol, server] of Object.entries({ tcp, udp })) {
        const isTcp = protocol === 'tcp';
        await text(protocol.toUpperCase() + '工具').click();
        const card = page.locator('.' + protocol + '-config-card');
        const port = card.locator('input').nth(1);
        await port.fill(String(server.address().port));
        await port.blur();
        await button(isTcp ? '建立连接' : '打开').click();
        await expect(card.getByRole('status')).toHaveText(isTcp ? '已连接' : '就绪');
        if (!isTcp) await text('十六进制').click();
        await page.locator('.' + protocol + '-send-input').fill(isTcp ? 'echo' : 'ff 00-aa:21');
        await button('发送').click();
        await expect(page.locator('.' + protocol + '-log-recv').last()).toContainText(isTcp ? 'echo' : 'ff00aa21');
        await expect(page.locator('.' + protocol + '-traffic-info')).toContainText('发送 4 B / 接收 4 B');
        await card.getByRole('button', { name: isTcp ? '结束连接' : '关闭', exact: true }).click();
        await expect(card.getByRole('status')).toHaveText('已关闭');
    }
    await text('字符串生成').click();
    await expect(id('string-result-textarea')).toHaveValue('line1 and 1\nline2 and 2');
    const settings = page.locator('.tools-settings');
    const limit = settings.locator('#tools-string-history-limit');
    await Promise.all([page.waitForResponse(origin + '/api/v2/tools/settings'), page.goto(origin + '/#/settings')]);
    await limit.fill('15');
    await limit.blur();
    const savedSettings = await action(settings.getByRole('button', { name: '保存设置' }), 'settings', 'PUT');
    assert.equal(savedSettings.config.stringGenerator.maxStringHistory, 15);
    await page.reload();
    await expect(limit).toHaveValue('15');
    assert.deepEqual(errors, []);
}

async function main() {
    await fs.access(binary, fs.constants.X_OK);
    await fs.access(chromium.executablePath(), fs.constants.X_OK);
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'netnexus-tools-'));
    const child = spawn(binary, ['--listen', host + ':0', '--data-dir', dir, '--syslog-loopback'], {
        stdio: ['ignore', 'pipe', 'inherit']
    });
    const target = http.createServer((_req, res) => res.end('local response'));
    const tcp = net.createServer(socket => socket.on('error', () => socket.destroy()).pipe(socket));
    const udp = dgram.createSocket('udp4');
    udp.on('message', (data, source) => udp.send(data, source.port, source.address));
    let browser;
    try {
        const origin = await originOf(child);
        const code = (await fs.readFile(path.join(dir, 'access-token'), 'utf8')).trim();
        await Promise.all(
            [target.listen(0, host), tcp.listen(0, host), udp.bind(0, host)].map(s => once(s, 'listening'))
        );
        browser = await chromium.launch();
        const page = await browser.newPage({ viewport: { width: 1400, height: 980 } });
        await verify(page, origin, code, { target, tcp, udp });
        console.log('Rust UI passed all eight tools with local fixtures');
    } finally {
        target.close();
        tcp.close();
        udp.close();
        await browser?.close();
        if (child.pid && child.exitCode === null && !child.signalCode) {
            const exited = once(child, 'exit');
            child.kill();
            await exited;
        }
        await fs.rm(dir, { recursive: true, force: true });
    }
}

main().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
