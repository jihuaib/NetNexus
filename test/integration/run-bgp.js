const { spawnSync } = require('node:child_process');
const { readdirSync, readlinkSync } = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '../..');
const directory = path.join(__dirname, 'bgp');
const vlanTest = 'vlan-peers.js';
const target = process.argv[2];
const scripts = readdirSync(directory, { withFileTypes: true })
    .filter(entry => entry.isFile() && entry.name.endsWith('.js'))
    .map(entry => entry.name)
    .filter(name => !target || name === target)
    .sort();

if (scripts.length === 0) {
    console.error(`No matching BGP interoperability script in test/integration/bgp/ (${target || '*.js'})`);
    process.exit(1);
}

const electron = require('electron');
let failures = 0;
for (const name of scripts) {
    console.log(`\n==> ${name}`);
    const script = path.join(directory, name);
    // Only the VLAN lab needs CAP_NET_ADMIN. Map the runner to root inside an anonymous namespace.
    const command = name === vlanTest ? 'unshare' : electron;
    const args =
        name === vlanTest
            ? ['--user', '--map-root-user', '--net', electron, script, readlinkSync('/proc/self/ns/net')]
            : [script];
    const result = spawnSync(command, args, {
        cwd: root,
        env: { ...process.env, ELECTRON_RUN_AS_NODE: '1', NODE_ENV: 'test' },
        stdio: 'inherit'
    });
    if (result.status !== 0 || result.error) {
        failures++;
        const reason = result.error?.message || result.signal || `exit code ${result.status}`;
        console.error(`${name} failed (${reason})`);
    }
}

console.log(`\nBGP interoperability: ${scripts.length - failures} passed, ${failures} failed`);
process.exitCode = failures ? 1 : 0;
