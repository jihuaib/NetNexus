const { defineConfig } = require('@playwright/test');

module.exports = defineConfig({
    testDir: __dirname,
    testMatch: '**/*.spec.js',
    outputDir: '../../rust/target/browser-results',
    timeout: 45000,
    expect: { timeout: 10000 },
    workers: 1,
    retries: 0,
    forbidOnly: true,
    reporter: 'list',
    use: { viewport: { width: 1440, height: 960 }, actionTimeout: 10000, navigationTimeout: 10000 }
});
