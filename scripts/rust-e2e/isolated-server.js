// No browser, Electron app, or working-tree resources in the server's cwd.
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { createInterface } = require('node:readline');
const { expect, stop } = require('./server');

async function withServer(request, use, { standalone = false } = {}) {
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'netnexus-isolated-'));
    const dataDir = path.join(dir, 'state');
    const name = 'netnexus-server' + (process.platform === 'win32' ? '.exe' : '');
    let binary = path.resolve(__dirname, '../../rust/target/debug', name);
    let server;
    try {
        const env = { ...process.env };
        if (standalone) {
            await fs.copyFile(binary, path.join(dir, name));
            binary = path.join(dir, name);
            await fs.chmod(binary, 0o700);
            env.PATH = dir;
            env.HOME = dir;
            for (const key of Object.keys(env)) {
                if (/LIBYANG|YANG_MODULE|^(DY)?LD_LIBRARY_PATH/.test(key)) delete env[key];
            }
        }
        server = spawn(binary, ['--listen', '127.0.0.1:0', '--data-dir', dataDir], {
            cwd: dir,
            env,
            stdio: ['ignore', 'pipe', 'inherit']
        });
        const lines = createInterface({ input: server.stdout });
        const [ready] = await Promise.race([
            once(lines, 'line', { signal: AbortSignal.timeout(15000) }),
            once(server, 'exit').then(([code]) => {
                throw new Error('Isolated server exited ' + code);
            })
        ]).finally(() => lines.close());
        expect(ready).toMatch(/^Listening on http:\/\/127\.0\.0\.1:\d+$/);
        const origin = ready.slice('Listening on '.length);
        const headers = { Origin: origin };
        const call = async (resource, method = 'GET', data, revision) => {
            const options = { method, data, headers: { ...headers } };
            if (revision !== undefined) options.headers['If-Match'] = String(revision);
            const response = await request.fetch(origin + '/api/v2/' + resource, options);
            const body = await response.json();
            expect(response.status(), resource + ' ' + body.msg).toBe(200);
            expect(body.status).toBe('success');
            return body;
        };
        const api = async (...args) => (await call(...args)).data;
        const code = (await fs.readFile(path.join(dataDir, 'access-token'), 'utf8')).trim();
        headers.Authorization = 'Bearer ' + (await api('session', 'POST', { code })).token;
        await use({ dir: dataDir, api, call, pid: server.pid });
        expect(server.exitCode).toBeNull();
        expect(server.signalCode).toBeNull();
    } finally {
        if (server) await stop(server);
        await fs.rm(dir, { recursive: true, force: true });
    }
}

module.exports = { withServer };
