const { spawnSync } = require('node:child_process');
const { readdirSync } = require('node:fs');
const path = require('node:path');
const electron = require('electron');

const directory = path.join(__dirname, 'bgp');
const scripts = readdirSync(directory, { withFileTypes: true })
    .filter(entry => entry.isFile() && entry.name.endsWith('.js'))
    .map(entry => entry.name)
    .sort();

if (scripts.length === 0) {
    console.error('No BGP interoperability scripts found in test/integration/bgp/');
    process.exit(1);
}

let failures = 0;
for (const name of scripts) {
    console.log(`\n==> ${name}`);
    const result = spawnSync(electron, [path.join(directory, name)], {
        cwd: path.resolve(__dirname, '../..'),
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
