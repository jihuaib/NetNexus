// Manual Huawei lab only. Discovery (--list) needs neither the lab nor a running server.
const { defineConfig, devices } = require('@playwright/test');

module.exports = defineConfig({
    testDir: __dirname,
    testMatch: 'bmp-huawei-*live.spec.js',
    outputDir: '../../rust/target/huawei-results',
    timeout: 30000,
    expect: { timeout: 5000 },
    workers: 1,
    fullyParallel: false,
    retries: 0,
    forbidOnly: true,
    reporter: 'list',
    projects: [{ name: 'chromium', use: { ...devices['Desktop Chrome'] } }]
});
