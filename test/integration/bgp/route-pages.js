const { spawnSync } = require('node:child_process');
const { BgpE2eController } = require('../../../scripts/e2e-support/bgp');

async function run() {
    const port = process.env.E2E_PORT || String(await BgpE2eController.getFreePort());
    const result = spawnSync(
        process.execPath,
        [
            require.resolve('@playwright/test/cli'),
            'test',
            'test/e2e/bgp-gobgp.spec.js',
            'test/e2e/bgp-mvpn.spec.js',
            '--workers=1'
        ],
        {
            stdio: 'inherit',
            env: {
                ...process.env,
                ELECTRON_RUN_AS_NODE: '1',
                E2E_TARGET: 'browser',
                E2E_PORT: port,
                GOBGP_BGP_E2E: '1'
            }
        }
    );
    if (result.error) throw result.error;
    if (result.signal) throw new Error(`Playwright terminated by ${result.signal}`);
    process.exitCode = result.status;
}

run().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
