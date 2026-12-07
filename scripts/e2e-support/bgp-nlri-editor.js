const { expect } = require('./electron-test');

function ipv4TestPrefix(page) {
    return page.url().includes('/route-ipv4-label') ? 'bgp-ipv4-label' : 'bgp-ipv4';
}

async function openIpv4Section(page, section = 'nlri') {
    const prefix = ipv4TestPrefix(page);
    await expect(page.getByTestId(`${prefix}-save-workspace-button`)).toBeEnabled();
    await expect(async () => {
        const group = await page.getByTestId(`${prefix}-route-workspace`).getAttribute('data-active-group-id');
        await page.getByTestId(`${prefix}-tree-${section}-${group}`).click({ timeout: 1000 });
    }).toPass({ timeout: 8000 });
}

async function expandNlriPattern(page, field) {
    const toggle = page.getByTestId(`${ipv4TestPrefix(page)}-route-${field}-advanced`);
    if ((await toggle.getAttribute('aria-expanded')) === 'false') await toggle.click();
}

async function configurePrefixPaths(page, paths) {
    await openIpv4Section(page);
    const prefix = ipv4TestPrefix(page);
    await expandNlriPattern(page, 'prefix');
    await page.getByTestId(`${prefix}-route-prefix-repeat`).fill(String(paths));
    await expandNlriPattern(page, 'pathId');
    await page.getByTestId(`${prefix}-route-pathId-cycle`).fill(String(paths));
}

module.exports = { ipv4TestPrefix, openIpv4Section, expandNlriPattern, configurePrefixPaths };
