// Run after build:rust-ui and cargo build --manifest-path rust/Cargo.toml -p netnexus-server.
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const dgram = require('node:dgram');
const { once } = require('node:events');
const fs = require('node:fs/promises');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { chromium, expect } = require('@playwright/test');

const host = '127.0.0.1';
const binary =
    process.env.NETNEXUS_SERVER_BIN ||
    path.resolve(
        __dirname,
        '../rust/target/debug',
        process.platform === 'win32' ? 'netnexus-server.exe' : 'netnexus-server'
    );

function waitForServer(server) {
    return new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('Server did not report its URL')), 15000);
        let output = '';
        server.stdout.on('data', data => {
            output += data;
            const match = output.match(/Listening on (http:\/\/127\.0\.0\.1:\d+)/);
            if (match) {
                clearTimeout(timer);
                resolve(match[1]);
            }
        });
        server.once('exit', code => {
            clearTimeout(timer);
            reject(new Error('Server exited before listening: ' + code));
        });
        server.once('error', error => {
            clearTimeout(timer);
            reject(error);
        });
    });
}

async function temporaryPort() {
    const server = net.createServer().listen(0, host);
    await once(server, 'listening');
    const { port } = server.address();
    server.close();
    await once(server, 'close');
    return port;
}

async function sendUdp(port, text) {
    const socket = dgram.createSocket('udp4');
    try {
        await new Promise((resolve, reject) =>
            socket.send('<13>May 30 10:00:00 host test: ' + text, port, host, error =>
                error ? reject(error) : resolve()
            )
        );
    } finally {
        socket.close();
    }
}

async function saveFromAnotherClient(page, port) {
    const response = await page.evaluate(async port => {
        const url = '/api/v2/syslog/config';
        const headers = { Authorization: 'Bearer ' + sessionStorage.getItem('netnexus.session') };
        const { data } = await (await fetch(url, { headers })).json();
        const result = await fetch(url, {
            method: 'PUT',
            headers: { ...headers, 'If-Match': String(data.revision), 'Content-Type': 'application/json' },
            body: JSON.stringify({ ...data.config, port })
        });
        return result.status;
    }, port);
    assert.equal(response, 200);
}

async function verify(browser, origin, code) {
    const context = await browser.newContext({ viewport: { width: 1280, height: 820 } });
    const errors = [];
    context.on('page', page => {
        page.on('pageerror', error => errors.push(error.message));
        page.setDefaultTimeout(8000);
    });
    // Exercise the actual re-subscription path without replacing the server or its messages.
    await context.addInitScript(() => {
        window.WebSocket = class extends WebSocket {
            constructor(...args) {
                super(...args);
                window.closeTestSocket = () => this.close();
            }
        };
    });
    const page = await context.newPage();
    await page.goto(origin);
    await page.getByLabel('服务访问码').fill(code);
    await page.getByRole('button', { name: '连接服务' }).click();
    const connected = win => expect(win.getByTestId('connection-status')).toHaveText('实时连接正常');
    await connected(page);
    const port = await temporaryPort();
    const portInput = page.locator('input').first();
    await expect(portInput).toHaveValue('514');
    await expect(portInput).toBeEnabled();
    await saveFromAnotherClient(page, 1514);
    const conflict = page.waitForResponse(r => r.url().endsWith('/syslog/config') && r.request().method() === 'PUT');
    await page.getByRole('button', { name: '启动服务器' }).click();
    assert.equal((await conflict).status(), 409);
    await expect(portInput).toHaveValue('1514');
    await saveFromAnotherClient(page, 2514);
    await page.evaluate(() => window.dispatchEvent(new Event('netnexus:config-changed')));
    await expect(portInput).toHaveValue('2514');
    await portInput.fill(String(port));
    await portInput.blur();
    await page.getByRole('button', { name: '启动服务器' }).click();
    await expect(page.getByText('运行中', { exact: true })).toBeVisible();

    const popup = page.waitForEvent('popup');
    await page.getByTestId('open-syslog-monitor-window').click();
    const monitor = await popup;
    await connected(monitor);
    await sendUdp(port, 'netnexus-live-udp');
    await expect(monitor.getByText('netnexus-live-udp', { exact: true })).toBeVisible();
    const socket = net.createConnection(port, host);
    await once(socket, 'connect');
    socket.end('<34>1 2024-01-01T00:00:00Z router app - - - netnexus-live-tcp\n');
    await expect(monitor.getByText('netnexus-live-tcp', { exact: true })).toBeVisible();
    await monitor.getByRole('button', { name: '详情' }).first().click();
    await expect(monitor.getByText('原始报文')).toBeVisible();
    await monitor.evaluate(() => window.closeTestSocket());
    await expect(monitor.getByTestId('connection-status')).toContainText('连接中断');
    await sendUdp(port, 'netnexus-offline');
    await connected(monitor);
    await expect(monitor.getByText('netnexus-offline', { exact: true })).toBeVisible();
    await page.reload();
    await connected(page);
    await expect(page.getByText('运行中', { exact: true })).toBeVisible();
    await expect(portInput).toHaveValue(String(port));
    await monitor.getByTestId('clear-syslog-message-history').click();
    await expect(monitor.getByText('netnexus-offline', { exact: true })).toHaveCount(0);
    await monitor.close();
    await page.getByRole('button', { name: '停止服务器' }).click();
    await expect(page.getByText('已停止', { exact: true })).toBeVisible();

    await page.getByRole('link', { name: 'BMP 样例' }).click();
    await expect(page.getByText('共 48 条')).toBeVisible();
    await page.getByRole('button', { name: '下一页' }).click();
    await expect(page.getByText('第 2 / 3 页')).toBeVisible();
    await page.getByRole('link', { name: '设置' }).click();
    await page.getByText('深色').click();
    await expect(page.locator('html')).toHaveAttribute('data-theme-preset', 'dark');
    await page.getByRole('link', { name: '关于' }).click();
    await expect(page.getByText('实例 ID')).toBeVisible();
    await page.evaluate(() => localStorage.clear());
    await page.reload();
    await connected(page);
    await expect(page.locator('html')).toHaveAttribute('data-theme-preset', 'dark');
    await page.evaluate(() => sessionStorage.setItem('netnexus.session', 'invalid'));
    await page.reload();
    await expect(page.getByLabel('服务访问码')).toBeVisible();
    assert.equal(await page.evaluate(() => sessionStorage.getItem('netnexus.session')), null);
    assert.deepEqual(errors, []);
    await context.close();
}

async function main() {
    const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'netnexus-rust-ui-'));
    const server = spawn(binary, ['--listen', host + ':0', '--data-dir', directory, '--syslog-loopback'], {
        stdio: ['ignore', 'pipe', 'inherit']
    });
    let browser;
    try {
        const origin = await waitForServer(server);
        const code = (await fs.readFile(path.join(directory, 'access-token'), 'utf8')).trim();
        browser = await chromium.launch();
        await verify(browser, origin, code);
        console.log(
            'Rust UI passed: login, config conflict, Syslog TCP/UDP, monitor, reconnect, snapshot, BMP, theme, session expiry'
        );
    } finally {
        await browser?.close();
        if (server.pid && server.exitCode === null && !server.signalCode) {
            const closed = once(server, 'exit');
            server.kill();
            await closed;
        }
        await fs.rm(directory, { recursive: true, force: true });
    }
}

main().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
