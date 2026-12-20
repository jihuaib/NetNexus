const { defineConfig } = require('@playwright/test');
const browser = require('../rust-e2e/playwright.config');

module.exports = defineConfig({
    ...browser,
    testDir: __dirname,
    outputDir: '../../rust/target/interop-results',
    timeout: 12 * 60 * 1000
});
