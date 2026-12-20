const { defineConfig } = require('@playwright/test');

module.exports = defineConfig({
    testDir: __dirname,
    testMatch: 'vlan-peers.spec.js',
    outputDir: '../../rust/target/vlan-results',
    // Retain the peer's 10 minute Go build and the two 30 second session deadlines.
    timeout: 12 * 60 * 1000,
    workers: 1,
    retries: 0,
    forbidOnly: true,
    reporter: 'list'
});
