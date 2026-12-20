const { test, expect, stop } = require('./server');
const { getReleaseManifest } = require('../libyang-runtime-config');

const { openDevice } = require('./netconf');

async function dragSeparator(page, separator, deltaX, deltaY) {
    const box = await separator.boundingBox();
    expect(box).not.toBeNull();

    const startX = box.x + box.width / 2;
    const startY = box.y + box.height / 2;
    await page.mouse.move(startX, startY);
    await page.mouse.down();
    try {
        await page.mouse.move(startX + deltaX, startY + deltaY, { steps: 10 });
    } finally {
        await page.mouse.up();
    }
}

// Populate a fresh workspace through the same scoped operations as the renderer.
test('compiles and restores a YANG model through the server, then opens the workbench', async ({ app, page }) => {
    const workers = async () => {
        const { processes } = await app.api('processes');
        return processes.filter(p => p.displayName === 'YANG').map(p => p.pid);
    };
    expect(await workers()).toEqual([]);
    const { profileId, peer } = await openDevice(app);
    const started = await workers();
    expect(started).toHaveLength(1);
    expect(started[0]).not.toBe(app.pid);
    const files = [
        {
            filePath: 'ietf-interfaces.yang',
            source: `module ietf-interfaces {
            yang-version 1.1;
            namespace "urn:ietf:params:xml:ns:yang:ietf-interfaces";
            prefix if;
            revision 2018-02-20;
            container interfaces {
              list interface { key "name"; leaf name { type string; } leaf enabled { type boolean; default true; } }
            }
        }`
        }
    ];
    const imported = await app.api('yang/modules/import', 'POST', { profileId, files });
    expect(imported.summary).toMatchObject({ imported: 1, failed: 0 });
    const compiled = await app.api('yang/compile', 'POST', { profileId });
    expect(compiled).toMatchObject({ success: true, schemaAvailable: true, partialSchema: false });
    const restored = await app.api('yang/workspace', 'POST', { profileId });
    expect(restored.schemaAvailable).toBe(true);
    expect(await workers()).toEqual(started);
    for (const [route, text] of [
        ['connection', 'NETCONF'],
        ['modules', 'ietf-interfaces'],
        ['workspace', 'interfaces']
    ]) {
        await app.goto('yang/yang-' + route);
        await expect(page.locator('.yang-' + route + '-page:visible')).toContainText(text);
    }
    await expect(page.locator('.compiler-runtime-bar')).toHaveCount(0);
    await app.goto('settings');
    const settingsDialog = page.locator('.runtime-settings');
    await expect(
        settingsDialog.getByText('libyang ' + getReleaseManifest().libyangVersion, { exact: false })
    ).toBeVisible();

    await app.api('netconf/disconnect', 'POST', { profileId });
    const stopped = async () => {
        expect(await app.api('yang/runtime')).toMatchObject({
            running: false,
            processRunning: false,
            ready: false,
            workspaceAvailable: false
        });
        expect(await app.api('netconf/session', 'POST', { profileId })).toMatchObject({
            connected: false,
            processRunning: false
        });
        expect(await app.api('yang/modules', 'POST', { profileId })).toEqual([]);
        expect(await app.api('yang/workspace', 'POST', { profileId })).toMatchObject({
            profileId,
            processRunning: false,
            compileId: '',
            modules: [],
            schemaTree: null,
            schemaAvailable: false,
            summary: { moduleCount: 0, nodeCount: 0 },
            compiler: { available: false, source: 'stopped' }
        });
        expect(await app.api('yang/compiler')).toMatchObject({ available: false, source: 'stopped' });
        expect((await app.api('yang/runtime')).processRunning).toBe(false);
        expect(await workers()).toEqual([]);
    };
    await stopped();
    const token = await page.evaluate(() => sessionStorage.getItem('netnexus.session'));
    for (const [resource, input] of [
        ['modules/import', { files }],
        ['compile', {}],
        ['schema/roots', { compileId: restored.compileId }],
        ['rpc/validate', { compileId: restored.compileId }],
        ['workspace/clear', {}]
    ]) {
        const res = await page.request.post(app.origin + '/api/v2/yang/' + resource, {
            headers: { Origin: app.origin, Authorization: 'Bearer ' + token },
            data: { profileId, ...input }
        });
        expect(res.status(), resource).toBe(400);
        expect((await res.json()).msg).toContain('进程未启动');
    }
    await app.api('netconf/test', 'POST', { profileId });
    await stopped();
    await app.api('netconf/connect', 'POST', { profileId });
    expect(await workers()).toHaveLength(1);
    const reopened = await app.api('yang/workspace', 'POST', { profileId });
    expect(reopened.schemaAvailable).toBe(true);
    expect(reopened.compileId).toBeTruthy();
    expect(reopened.compileId).toBe(restored.compileId);
    expect(reopened.modules).toEqual(restored.modules);
    expect(reopened.schemaTree).toEqual(restored.schemaTree);
    await stop(peer);
    await expect.poll(async () => (await app.api('yang/runtime')).processRunning).toBe(false);
    await stopped();
});
test('coalesces workspace splitter pointer events into one visual frame', async ({ app, page }) => {
    await page.setViewportSize({ width: 1440, height: 1000 });
    await app.goto('yang/yang-workspace');

    const separator = page
        .locator('.yang-workspace-page:visible')
        .getByRole('separator', { name: '调整 Schema 树宽度' });
    await expect(separator).toBeVisible();

    const result = await separator.evaluate(async element => {
        const win = element.ownerDocument.defaultView;
        const documentRef = element.ownerDocument;
        const originalRequestAnimationFrame = win.requestAnimationFrame;
        const originalCancelAnimationFrame = win.cancelAnimationFrame;
        const callbacks = new Map();
        const pointerId = 731;
        let nextFrameId = 0;
        const separatorRect = element.getBoundingClientRect();
        const layout = element.closest('.workspace-layout');
        const schemaPanel = layout.querySelector('.schema-panel');
        const startX = separatorRect.x + separatorRect.width / 2;
        const startY = separatorRect.y + separatorRect.height / 2;
        const widthBefore = schemaPanel.getBoundingClientRect().width;
        const dispatchPointer = (target, type, clientX, buttons) =>
            target.dispatchEvent(
                new PointerEvent(type, {
                    bubbles: true,
                    cancelable: true,
                    pointerId,
                    pointerType: 'mouse',
                    isPrimary: true,
                    button: type === 'pointerdown' ? 0 : -1,
                    buttons,
                    clientX,
                    clientY: startY
                })
            );

        win.requestAnimationFrame = callback => {
            nextFrameId += 1;
            callbacks.set(nextFrameId, callback);
            return nextFrameId;
        };
        win.cancelAnimationFrame = frameId => callbacks.delete(frameId);

        try {
            dispatchPointer(element, 'pointerdown', startX, 1);
            for (let index = 1; index <= 100; index += 1) {
                dispatchPointer(documentRef, 'pointermove', startX + (120 * index) / 100, 1);
            }

            const scheduledFrames = callbacks.size;
            const widthBeforeFlush = schemaPanel.getBoundingClientRect().width;
            const pendingCallbacks = [...callbacks.values()];
            callbacks.clear();
            pendingCallbacks[0]?.(performance.now());
            await Promise.resolve();
            await Promise.resolve();
            const widthAfterFlush = schemaPanel.getBoundingClientRect().width;
            return { scheduledFrames, widthBefore, widthBeforeFlush, widthAfterFlush };
        } finally {
            dispatchPointer(documentRef, 'pointerup', startX + 120, 0);
            win.requestAnimationFrame = originalRequestAnimationFrame;
            win.cancelAnimationFrame = originalCancelAnimationFrame;
        }
    });

    expect(result.scheduledFrames).toBe(1);
    expect(Math.abs(result.widthBeforeFlush - result.widthBefore)).toBeLessThanOrEqual(1);
    expect(result.widthAfterFlush - result.widthBefore).toBeGreaterThan(100);
});

test('resizes the Schema, RPC messages, and full-height parameter tree without resizing containers', async ({
    app,
    page
}) => {
    await page.setViewportSize({ width: 1440, height: 1000 });
    await app.goto('yang/yang-workspace');

    const workspacePage = page.locator('.yang-workspace-page:visible');
    const workspaceLayout = workspacePage.locator('.workspace-layout');
    const schemaPanel = workspaceLayout.locator('.schema-panel');
    const operationPanel = workspaceLayout.locator('.workspace-operation-panel');
    const requestCard = operationPanel.locator('.operation-form-card');
    const responseCard = operationPanel.locator('.operation-result-card');
    const parameterPanel = operationPanel.getByRole('complementary', { name: '操作参数' });
    const treeSeparator = workspacePage.getByRole('separator', { name: '调整 Schema 树宽度' });
    const operationSeparator = operationPanel.getByRole('separator', {
        name: '调整 RPC 请求和响应高度'
    });
    const parameterSeparator = operationPanel.getByRole('separator', { name: '调整操作参数宽度' });

    await expect(treeSeparator).toBeVisible();
    await expect(treeSeparator).toHaveAttribute('aria-orientation', 'vertical');
    await expect(operationSeparator).toBeVisible();
    await expect(operationSeparator).toHaveAttribute('aria-orientation', 'horizontal');
    await expect(parameterSeparator).toBeVisible();
    await expect(parameterSeparator).toHaveAttribute('aria-orientation', 'vertical');

    const workspaceBefore = await workspaceLayout.boundingBox();
    const treeBefore = await schemaPanel.boundingBox();
    const operationBefore = await operationPanel.boundingBox();
    expect(workspaceBefore).not.toBeNull();
    expect(treeBefore).not.toBeNull();
    expect(operationBefore).not.toBeNull();
    expect(Math.abs(treeBefore.width - 320)).toBeLessThanOrEqual(1);
    const parameterInitial = await parameterPanel.boundingBox();
    expect(parameterInitial).not.toBeNull();
    expect(Math.abs(parameterInitial.y - operationBefore.y)).toBeLessThanOrEqual(1);
    expect(Math.abs(parameterInitial.height - operationBefore.height)).toBeLessThanOrEqual(1);

    await dragSeparator(page, treeSeparator, 120, 0);
    await expect.poll(async () => (await schemaPanel.boundingBox())?.width || 0).toBeGreaterThan(treeBefore.width + 90);

    const workspaceAfterTreeDrag = await workspaceLayout.boundingBox();
    const treeAfter = await schemaPanel.boundingBox();
    const operationAfterTreeDrag = await operationPanel.boundingBox();
    expect(workspaceAfterTreeDrag).not.toBeNull();
    expect(treeAfter).not.toBeNull();
    expect(operationAfterTreeDrag).not.toBeNull();

    const treeWidthIncrease = treeAfter.width - treeBefore.width;
    const operationWidthDecrease = operationBefore.width - operationAfterTreeDrag.width;
    expect(operationWidthDecrease).toBeGreaterThan(90);
    expect(Math.abs(treeWidthIncrease - operationWidthDecrease)).toBeLessThanOrEqual(2);
    expect(Math.abs(workspaceAfterTreeDrag.width - workspaceBefore.width)).toBeLessThanOrEqual(1);
    expect(Math.abs(workspaceAfterTreeDrag.height - workspaceBefore.height)).toBeLessThanOrEqual(1);

    const requestBefore = await requestCard.boundingBox();
    const responseBefore = await responseCard.boundingBox();
    const parameterBefore = await parameterPanel.boundingBox();
    const operationBeforeRowDrag = await operationPanel.boundingBox();
    expect(requestBefore).not.toBeNull();
    expect(responseBefore).not.toBeNull();
    expect(parameterBefore).not.toBeNull();
    expect(operationBeforeRowDrag).not.toBeNull();

    await dragSeparator(page, parameterSeparator, -90, 0);
    await expect
        .poll(async () => (await parameterPanel.boundingBox())?.width || 0)
        .toBeGreaterThan(parameterBefore.width + 70);
    const requestAfterParameterDrag = await requestCard.boundingBox();
    const responseAfterParameterDrag = await responseCard.boundingBox();
    const parameterAfterDrag = await parameterPanel.boundingBox();
    expect(requestAfterParameterDrag).not.toBeNull();
    expect(responseAfterParameterDrag).not.toBeNull();
    expect(parameterAfterDrag).not.toBeNull();
    expect(requestBefore.width - requestAfterParameterDrag.width).toBeGreaterThan(70);
    expect(Math.abs(requestAfterParameterDrag.width - responseAfterParameterDrag.width)).toBeLessThanOrEqual(1);

    await dragSeparator(page, operationSeparator, 0, 100);
    await expect
        .poll(async () => (await requestCard.boundingBox())?.height || 0)
        .toBeGreaterThan(requestBefore.height + 70);

    const requestAfter = await requestCard.boundingBox();
    const responseAfter = await responseCard.boundingBox();
    const operationAfterRowDrag = await operationPanel.boundingBox();
    expect(requestAfter).not.toBeNull();
    expect(responseAfter).not.toBeNull();
    expect(operationAfterRowDrag).not.toBeNull();

    const requestHeightIncrease = requestAfter.height - requestBefore.height;
    const responseHeightDecrease = responseBefore.height - responseAfter.height;
    expect(responseHeightDecrease).toBeGreaterThan(70);
    expect(Math.abs(requestHeightIncrease - responseHeightDecrease)).toBeLessThanOrEqual(2);
    expect(Math.abs(operationAfterRowDrag.width - operationBeforeRowDrag.width)).toBeLessThanOrEqual(1);
    expect(Math.abs(operationAfterRowDrag.height - operationBeforeRowDrag.height)).toBeLessThanOrEqual(1);
    const parameterAfterRowDrag = await parameterPanel.boundingBox();
    expect(Math.abs(parameterAfterRowDrag.width - parameterAfterDrag.width)).toBeLessThanOrEqual(1);
    expect(Math.abs(parameterAfterRowDrag.height - operationAfterRowDrag.height)).toBeLessThanOrEqual(1);

    await parameterPanel.getByRole('button', { name: '隐藏', exact: true }).click();
    await expect(parameterSeparator).toBeHidden();
    await expect.poll(async () => (await parameterPanel.boundingBox())?.width || 0).toBeLessThanOrEqual(40);
    const requestWhileParametersHidden = await requestCard.boundingBox();
    expect(requestWhileParametersHidden.width).toBeGreaterThan(requestAfterParameterDrag.width + 300);
    await parameterPanel.getByRole('button', { name: '展开操作参数', exact: true }).click();
    await expect(parameterSeparator).toBeVisible();
    await expect
        .poll(async () => (await parameterPanel.boundingBox())?.width || 0)
        .toBeGreaterThan(parameterBefore.width + 70);

    await treeSeparator.press('End');
    await expect.poll(async () => (await operationPanel.boundingBox())?.width || 0).toBeLessThanOrEqual(422);
    await expect.poll(async () => (await parameterPanel.boundingBox())?.width || 0).toBeLessThanOrEqual(100);
    const narrowParameterBox = await parameterPanel.boundingBox();
    const narrowResetBox = await parameterPanel.getByRole('button', { name: '重置', exact: true }).boundingBox();
    const narrowHideBox = await parameterPanel.getByRole('button', { name: '隐藏', exact: true }).boundingBox();
    expect(narrowParameterBox).not.toBeNull();
    expect(narrowResetBox).not.toBeNull();
    expect(narrowHideBox).not.toBeNull();
    expect(narrowResetBox.x).toBeGreaterThanOrEqual(narrowParameterBox.x);
    expect(narrowHideBox.x + narrowHideBox.width).toBeLessThanOrEqual(
        narrowParameterBox.x + narrowParameterBox.width + 1
    );
});
