const { defineConfig } = require('@playwright/test');
const browser = require('../rust-e2e/playwright.config');
module.exports = defineConfig({
    ...browser,
    testDir: __dirname,
    timeout: 30000,
    expect: { timeout: 5000 },
    outputDir: '../../rust/target/desktop-settings-results'
});
