const { test: base, expect } = require('@playwright/test');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { createInterface } = require('node:readline');
const path = require('node:path');
const { stop } = require('../rust-e2e/server');

const sessions = new WeakMap();
const test = base.extend({
    desktop: [
        async ({ page }, use) => {
            const binary = 'ci_desktop' + (process.platform === 'win32' ? '.exe' : '');
            const child = spawn(path.resolve(__dirname, '../../rust/target/debug/examples/', binary), [], {
                stdio: ['pipe', 'pipe', 'inherit']
            });
            const exit = once(child, 'exit');
            const stdout = createInterface({ input: child.stdout });
            const calls = [];
            const state = { child, calls, frames: [], version: null, marks: [] };
            sessions.set(page, state);
            try {
                const [url] = await once(stdout, 'line', { signal: AbortSignal.timeout(15000) });
                stdout.on('line', action => calls.push(action));
                page.on('websocket', socket =>
                    socket.on('framereceived', ({ payload }) => {
                        const event = JSON.parse(payload.toString());
                        if (event.type === 'desktop:update') state.frames.push(event.data);
                    })
                );
                await page.goto(url);
                await expect(page.locator('.main-layout')).toBeVisible();
                const log = page.getByRole('dialog', { name: '更新日志', exact: true });
                await log.getByRole('button', { name: '知道了', exact: true }).click();
                await expect(log).not.toBeVisible();
                await expect.poll(() => state.frames[0]?.phase).toBe('idle');
                page.on('request', request => {
                    if (request.method() === 'PUT' && new URL(request.url()).pathname === '/api/v2/desktop/changelog') {
                        state.marks.push(request.postDataJSON());
                    }
                });
                await use(state);
            } finally {
                sessions.delete(page);
                child.stdin.end();
                const timeout = setTimeout(() => stop(child), 5000);
                try {
                    const [code] = await exit;
                    expect(code).toBe(0);
                } finally {
                    clearTimeout(timeout);
                    stdout.close();
                }
            }
        },
        { auto: true }
    ]
});

async function emitUpdate(page, type, data = {}) {
    const session = sessions.get(page);
    const phase = {
        'checking-for-update': 'checking',
        'update-not-available': 'current',
        'update-available': 'available',
        'update-downloaded': 'ready',
        'download-started': 'downloading',
        'download-progress': 'downloading',
        'update-error': 'failed'
    }[type];
    if (!phase) throw new Error('Unexpected update ' + type);
    if (phase === 'current' || phase === 'checking' || phase === 'failed') session.version = null;
    if (data.version) session.version = data.version;
    const next = session.frames.length + 1;
    session.child.stdin.write(
        JSON.stringify({
            phase,
            version: session.version,
            releaseNotes: data.releaseNotes,
            percent: data.percent,
            statusText: data.error
        }) + '\n'
    );
    await expect.poll(() => session.frames.length).toBeGreaterThanOrEqual(next);
}
module.exports = { test, expect, emitUpdate };
