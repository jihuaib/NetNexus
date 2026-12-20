// Each test gets an authenticated, isolated copy of the standalone Rust product.
// The only startup flags affecting listeners restrict them to loopback.
const { test: base, expect } = require('@playwright/test');
const { spawn, execFile } = require('node:child_process');
const { once } = require('node:events');
const { createInterface } = require('node:readline');
const { promisify } = require('node:util');
const fs = require('node:fs/promises');
const net = require('node:net');
const dgram = require('node:dgram');
const os = require('node:os');
const path = require('node:path');

const host = '127.0.0.1';
const binary = name =>
    path.resolve(__dirname, '../../rust/target/debug/netnexus-' + name + (process.platform === 'win32' ? '.exe' : ''));
const run = promisify(execFile);

async function port(udp = false) {
    const socket = udp ? dgram.createSocket('udp4') : net.createServer();
    const ready = once(socket, 'listening');
    if (udp) socket.bind(0, host);
    else socket.listen(0, host);
    await ready;
    const selected = socket.address().port;
    await new Promise(resolve => socket.close(resolve));
    return selected;
}

async function stop(proc) {
    if (!proc.pid || proc.exitCode !== null || proc.signalCode !== null) return;
    const exited = once(proc, 'exit');
    proc.kill();
    const force = setTimeout(() => proc.kill('SIGKILL'), 5000);
    try {
        await exited;
    } finally {
        clearTimeout(force);
    }
}

const test = base.extend({
    app: async ({ page, context }, use) => {
        const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'netnexus-browser-'));
        const server = spawn(
            binary('server'),
            [
                '--listen',
                host + ':0',
                '--data-dir',
                dir,
                '--transfer-loopback',
                '--syslog-loopback',
                '--services-loopback'
            ],
            { stdio: ['ignore', 'pipe', 'inherit'] }
        );
        const peers = [];
        const errors = [];
        const register = win => win.on('pageerror', e => errors.push(e.message));
        register(page);
        context.on('page', register);
        const lines = createInterface({ input: server.stdout });
        try {
            const [line] = await Promise.race([
                once(lines, 'line', { signal: AbortSignal.timeout(15000) }),
                once(server, 'exit').then(([code]) => {
                    throw new Error('Server startup failed, exit ' + code);
                })
            ]);
            expect(line).toMatch(/^Listening on http:\/\/127\.0\.0\.1:\d+$/);
            const origin = line.slice('Listening on '.length);
            const code = (await fs.readFile(path.join(dir, 'access-token'), 'utf8')).trim();
            await page.goto(origin);
            await page.getByLabel('服务访问码').fill(code);
            await page.getByRole('button', { name: '连接服务' }).click();
            await expect(page.getByTestId('connection-status')).toHaveText('实时连接正常');
            const token = await page.evaluate(() => sessionStorage.getItem('netnexus.session'));
            const api = async (resource, method = 'GET', data, revision) => {
                const headers = { Origin: origin, Authorization: 'Bearer ' + token };
                if (revision !== undefined) headers['If-Match'] = String(revision);
                const res = await page.request.fetch(origin + '/api/v2/' + resource, {
                    method,
                    headers,
                    data,
                    timeout: 10000
                });
                const body = await res.json();
                expect(res.status(), resource + ' ' + body.msg).toBe(200);
                expect(body.status).toBe('success');
                return body.data;
            };
            const config = async (protocol, patch) => {
                const resource = protocol + '/config';
                const previous = await api(resource);
                return api(resource, 'PUT', { ...previous.config, ...patch }, previous.revision);
            };
            const goto = async route => page.goto(origin + '/#/' + route);
            const peer = (...args) => {
                const child = spawn(binary('lab'), args.map(String), { stdio: ['pipe', 'pipe', 'inherit'] });
                child.events = [];
                createInterface({ input: child.stdout }).on('line', line => {
                    if (line.startsWith('{')) child.events.push(JSON.parse(line));
                });
                peers.push(child);
                return child;
            };
            await use({ dir, origin, api, config, goto, peer, pid: server.pid });
            expect(errors).toEqual([]);
            expect(server.exitCode).toBeNull();
            expect(server.signalCode).toBeNull();
        } finally {
            lines.close();
            await Promise.all(peers.map(stop));
            await stop(server);
            await fs.rm(dir, { recursive: true, force: true });
        }
    }
});

const lab = async (...args) => (await run(binary('lab'), args.map(String), { timeout: 15000 })).stdout;
const events = text =>
    text
        .trim()
        .split(/\r?\n/)
        .map(line => JSON.parse(line));
async function field(page, index, value) {
    const input = page.locator('input:visible').nth(index);
    await input.fill(String(value));
    await input.blur();
}

async function toggle(page, protocol, running) {
    const label = protocol === 'bgp' ? 'BGP' : '服务器';
    const response = page.waitForResponse(
        r => r.url().endsWith('/' + protocol + '/runtime') && r.request().method() === 'PUT'
    );
    await page.getByRole('button', { name: (running ? '启动' : '停止') + label, exact: true }).click();
    const result = await response;
    const body = await result.json();
    expect(result.status(), body.msg).toBe(200);
    expect(body.data.running).toBe(running);
}

module.exports = { test, expect, host, port, field, toggle, lab, events, stop };
