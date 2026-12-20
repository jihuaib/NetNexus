// Exercise the original large RPC workflow over NETCONF 1.1 and SSH.
const fs = require('node:fs/promises');
const { test, expect } = require('./server');
const { connectDevice } = require('./netconf');

const MAX_RENDERED_REPLY_CHARACTERS = 256 * 1024;
const LARGE_REPLY_HEAD_PROBE = 'NETNEXUS_LARGE_RPC_REPLY_HEAD_PROBE';
const OMITTED_PAYLOAD_SENTINEL = 'NETNEXUS_FULL_RPC_REPLY_MUST_NOT_REACH_RENDERER';

const MODEL = 'urn:netnexus:params:xml:ns:yang:mock-device';
const INTERFACE_COUNT = 6800;
const TAIL_PROBE = 'NETNEXUS_LARGE_RPC_REPLY_TAIL_PROBE';

async function seedDevice(app) {
    const profileId = await connectDevice(app);

    // Populate real YANG list entries in the disposable lab datastore. Position
    // the omitted sentinel well outside both retained portions of the preview.
    const interfaces = Array.from({ length: INTERFACE_COUNT }, (_, i) => {
        const description =
            i === INTERFACE_COUNT / 2 ? OMITTED_PAYLOAD_SENTINEL : i === INTERFACE_COUNT - 1 ? TAIL_PROBE : 'test';
        return `<interface><name>test-${i}</name><description>${description}</description></interface>`;
    }).join('');
    const rpc =
        '<edit-config><target><running/></target><config>' +
        `<system xmlns="${MODEL}"><contact>${LARGE_REPLY_HEAD_PROBE}</contact></system>` +
        `<interfaces xmlns="${MODEL}">${interfaces}</interfaces></config></edit-config>`;
    const edited = await app.api('netconf/rpc', 'POST', { profileId, rpc });
    expect(edited.errors).toEqual([]);
    expect(edited.ok).toBe(true);
}

test('large NETCONF RPC replies keep result and history lightweight and save complete XML', async ({ app, page }) => {
    await seedDevice(app);
    await app.goto('yang/yang-workspace');
    await page.evaluate(() => {
        window.__largeRpcReplyParseCount = 0;
        const nativeParseFromString = DOMParser.prototype.parseFromString;
        DOMParser.prototype.parseFromString = function parseFromString(source, type) {
            if (String(source).includes('NETNEXUS_LARGE_RPC_REPLY_HEAD_PROBE')) {
                window.__largeRpcReplyParseCount += 1;
            }
            return nativeParseFromString.call(this, source, type);
        };
    });

    const operationPanel = page.locator('.workspace-operation-panel');
    const replyResponse = page.waitForResponse(response => response.url().endsWith('/api/v2/netconf/operations'));
    await operationPanel.getByRole('button', { name: '执行 get', exact: true }).click();
    const { data: reply } = await (await replyResponse).json();
    expect(reply.replyBytes).toBeGreaterThan(1024 * 1024);
    expect(reply.replyTruncated).toBe(true);
    expect(reply.replyFileToken).toBeTruthy();
    expect(JSON.stringify(reply)).not.toContain(OMITTED_PAYLOAD_SENTINEL);
    const resultCard = operationPanel.locator('.operation-result-card');
    await expect(resultCard).toContainText('成功');
    await expect(resultCard).toContainText(/(?:响应|内容).*(?:截断|预览)/u);
    const resultEditor = resultCard.locator('.rpc-result');
    const resultInput = resultEditor.getByRole('textbox', { name: 'RPC 响应 XML' });
    await expect(resultInput).toBeVisible();
    const renderedReply = await resultInput.inputValue();
    expect(renderedReply.length).toBeLessThanOrEqual(MAX_RENDERED_REPLY_CHARACTERS);
    expect(renderedReply).toContain(LARGE_REPLY_HEAD_PROBE);
    expect(renderedReply).toContain(TAIL_PROBE);
    expect(renderedReply).toBe(reply.reply);
    expect(renderedReply).not.toContain(OMITTED_PAYLOAD_SENTINEL);
    await expect(resultEditor.locator('[data-xml-highlight-layer]')).toHaveCount(0);
    await expect(resultEditor.locator('[data-xml-line-number-gutter]')).toHaveCount(0);
    await expect(resultCard.locator('.xml-display-toggle')).toHaveCount(0);
    expect(await page.evaluate(() => window.__largeRpcReplyParseCount)).toBe(0);

    const saves = [];
    page.on('request', request => {
        if (request.url().endsWith('/api/v2/netconf/replies/download')) saves.push(request.postDataJSON());
    });
    async function saveReply(container, total) {
        const saveButton = container.getByRole('button', { name: /保存完整响应/u });
        await expect(saveButton).toBeEnabled();
        const [download] = await Promise.all([page.waitForEvent('download'), saveButton.click()]);
        expect(saves).toHaveLength(total);
        expect(saves[total - 1]).toMatchObject({ token: reply.replyFileToken });
        return fs.readFile(await download.path(), 'utf8');
    }
    const file = await saveReply(resultCard, 1);
    expect(Buffer.byteLength(file)).toBe(reply.replyBytes);
    expect(file).toContain(LARGE_REPLY_HEAD_PROBE);
    expect(file).toContain(OMITTED_PAYLOAD_SENTINEL);
    expect(file).toContain(TAIL_PROBE);
    expect((file.match(/<name>test-\d+<\/name>/g) || []).length).toBe(INTERFACE_COUNT);

    await page.getByRole('button', { name: '执行记录', exact: true }).click();
    const historyDrawer = page.getByRole('dialog', { name: 'NETCONF 执行记录' });
    await expect(historyDrawer).toBeVisible();
    const historyItems = historyDrawer.getByTestId('netconf-history-item');
    await expect(historyItems).toHaveCount(1);
    await expect(historyItems.first()).toContainText('成功');
    await expect(historyDrawer.getByText(/(?:内容已截断|仅显示预览)/u)).toBeVisible();

    const historyReply = historyDrawer.getByTestId('netconf-history-reply');
    const historyReplyValue = await historyReply.inputValue();
    expect(historyReplyValue.length).toBeLessThanOrEqual(MAX_RENDERED_REPLY_CHARACTERS);
    expect(historyReplyValue).not.toContain(OMITTED_PAYLOAD_SENTINEL);
    const historyEditor = historyReply.locator('xpath=..');
    await expect(historyEditor.locator('[data-xml-highlight-layer]')).toHaveCount(0);
    await expect(historyEditor.locator('[data-xml-line-number-gutter]')).toHaveCount(0);
    expect(await saveReply(historyDrawer, 2)).toBe(file);
    expect(await page.evaluate(() => window.__largeRpcReplyParseCount)).toBe(0);

    await historyDrawer.getByRole('button', { name: '关闭', exact: true }).click();
    await expect(historyDrawer).toBeHidden();
    await resultCard.getByRole('button', { name: '清空', exact: true }).click();
    await expect(resultCard.getByText('执行操作后在这里查看 rpc-reply', { exact: true })).toBeVisible();
});
