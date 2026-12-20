const { defineConfig } = require('@playwright/test');
module.exports = defineConfig({
    testDir: __dirname,
    outputDir: '../../rust/target/powershell-results',
    timeout: 60000,
    workers: 1,
    retries: 0,
    forbidOnly: true,
    reporter: 'list'
});
