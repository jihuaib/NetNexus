// Run only on Linux. The Playwright worker verifies both network and user
// namespaces before creating any links. It uses the request fixture only.
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { readlinkSync } = require('node:fs');
const path = require('node:path');

assert.equal(process.platform, 'linux', 'The VLAN lab requires Linux user and network namespaces');
const root = path.resolve(__dirname, '../..');
const outer = readlinkSync('/proc/self/ns/net');
const outerUser = readlinkSync('/proc/self/ns/user');
let init;
try {
    init = readlinkSync('/proc/1/ns/net');
} catch (error) {
    // An unprivileged runner may need its parent to read PID 1's namespace.
    if (!['EACCES', 'EPERM'].includes(error.code) || !process.env.NETNEXUS_INIT_NET_NS) throw error;
    init = process.env.NETNEXUS_INIT_NET_NS;
}
assert.match(init, /^net:\[\d+\]$/u);

// Populate Go's module and compiler caches before losing network access.
// startGoBgpTool builds the same command in its own temporary directory.
const env = { ...process.env, GOWORK: 'off' };
const cwd = path.join(root, 'scripts/e2e-support/gobgp');
const options = { cwd, env, timeout: 10 * 60 * 1000 };
const cache = execFileSync('go', ['env', '-json', 'GOPATH', 'GOMODCACHE', 'GOCACHE'], options);
Object.assign(env, JSON.parse(cache.toString()));
execFileSync('go', ['build', '-mod=readonly', '-o', '/dev/null', './cmd/vlan-peers'], {
    ...options,
    stdio: 'inherit'
});

execFileSync(
    'unshare',
    [
        '--user',
        '--map-root-user',
        '--net',
        process.execPath,
        path.join(root, 'node_modules/@playwright/test/cli.js'),
        'test',
        '--config',
        path.join(__dirname, 'playwright.config.js')
    ],
    {
        cwd: root,
        stdio: 'inherit',
        env: {
            ...env,
            NODE_ENV: 'test',
            NETNEXUS_INIT_NET_NS: init,
            NETNEXUS_OUTER_NET_NS: outer,
            NETNEXUS_OUTER_USER_NS: outerUser
        }
    }
);
