const { expect } = require('@playwright/test');
const { FeaturePageE2eController } = require('./page-controller');
const { featurePageBrowserMockScript } = require('./page-browser-mocks');

async function setupFeaturePagesE2e(page) {
    const controller = new FeaturePageE2eController();
    await controller.init();
    let disposed = false;

    await page.exposeFunction('__featureE2eCall', (method, ...args) => controller.call(method, ...args));
    controller.onEvent(event => {
        if (disposed) return;
        page.evaluate(({ type, data }) => window.__featureE2eEmit?.(type, data), event).catch(() => {});
    });

    await page.addInitScript({ content: featurePageBrowserMockScript });

    return {
        controller,
        async cleanup() {
            disposed = true;
            await controller.cleanup();
        }
    };
}

async function recordStep(test, title) {
    await test.step(title, async () => {});
}

async function expectAnyTextVisible(page, text, options = {}) {
    const timeout = options.timeout || 10000;
    const locator = page.getByText(text);

    await expect
        .poll(
            async () => {
                const count = await locator.count();
                for (let index = 0; index < count; index += 1) {
                    if (await locator.nth(index).isVisible()) {
                        return true;
                    }
                }
                return false;
            },
            { timeout }
        )
        .toBe(true);
}

async function selectTabsItem(page, tabs, name) {
    const targetTab = tabs.getByRole('tab', { name, exact: true, includeHidden: true });
    await expect(targetTab).toHaveCount(1);

    if ((await targetTab.getAttribute('aria-hidden')) !== 'true') {
        await targetTab.click();
        return;
    }

    const overflowTriggers = tabs.locator('.nn-tabs-overflow-button:visible');
    const triggerCount = await overflowTriggers.count();
    for (let index = 0; index < triggerCount; index += 1) {
        const trigger = overflowTriggers.nth(index);
        const menuId = await trigger.getAttribute('aria-controls');
        if (!menuId) continue;

        await trigger.click();
        const menu = page.locator(`[id=${JSON.stringify(menuId)}]`);
        await expect(menu).toBeVisible();
        const menuItem = menu.getByRole('menuitem', { name, exact: true });
        if ((await menuItem.count()) > 0) {
            await menuItem.click();
            return;
        }

        await trigger.click();
        await expect(menu).toBeHidden();
    }

    throw new Error(`Unable to select tab "${name}" from the visible tabs or overflow menus`);
}

function formatEvents(events) {
    return events
        .map(event => event.event + (event.command ? ' ' + event.command : '') + (event.line ? ' ' + event.line : ''))
        .join(' -> ');
}

async function verifyPage(test, page, pageCase) {
    await test.step('Verify ' + pageCase.route, async () => {
        await recordStep(test, 'Input: route=' + pageCase.route + ', mockData=enabled');

        await page.goto(pageCase.route);
        await expectAnyTextVisible(page, pageCase.title, { timeout: 10000 });
        if (pageCase.expectText) {
            await expectAnyTextVisible(page, pageCase.expectText, { timeout: 10000 });
        }
        await page.waitForTimeout(100);
        await expect(
            page.locator('.nn-toast-error'),
            'error notifications after opening ' + pageCase.route
        ).toHaveCount(0);

        await recordStep(
            test,
            'Output: title="' +
                pageCase.title +
                '" visible=true' +
                (pageCase.expectText ? ', expectedText="' + pageCase.expectText + '" visible=true' : '')
        );
    });
}

module.exports = {
    selectTabsItem,
    formatEvents,
    recordStep,
    setupFeaturePagesE2e,
    expectAnyTextVisible,
    verifyPage
};
