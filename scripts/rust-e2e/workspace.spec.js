const { test, expect } = require('./server');

test('string-generator  表单、原始请求和结果逐行一致', async ({ page, app }) => {
    const input = {
        template: 'set interface ge-0/0/{A} description port-{A}',
        placeholder: '{A}',
        start: '7',
        end: '9'
    };
    await app.goto('tools/string-generator');
    await expect(page.getByTestId('string-generator-page')).toBeVisible();
    const calls = [];
    page.on('request', req => {
        if (req.url().endsWith('/tools/strings') && req.method() === 'POST') calls.push(req.postDataJSON());
    });
    for (const [name, value] of Object.entries(input)) await page.getByTestId('string-' + name + '-input').fill(value);
    await page.getByTestId('string-generate-button').click();
    await expect(page.getByTestId('string-result-textarea')).toHaveValue(
        [7, 8, 9].map(i => 'set interface ge-0/0/' + i + ' description port-' + i).join('\n')
    );
    expect(calls).toEqual([input]);
});

test('string-generator  跨刷新复用和清除历史', async ({ page, app }) => {
    const input = { template: 'hostname leaf-{A}', placeholder: '{A}', start: '3', end: '4' };
    expect(await app.api('tools/strings', 'POST', input)).toEqual(['hostname leaf-3', 'hostname leaf-4']);
    await app.goto('tools/string-generator');
    await page.reload();
    const open = page.getByTestId('string-history-button');
    await open.click();
    const modal = page.getByTestId('string-history-modal');
    await expect(modal).toBeVisible();
    for (const value of ['hostname leaf-{A}', '3', '4']) await expect(modal).toContainText(value);
    const sent = page.waitForRequest(req => req.url().endsWith('/tools/strings') && req.method() === 'POST');
    await page.getByTestId('string-history-use-button').click();
    expect((await sent).postDataJSON()).toEqual(input);
    for (const [name, value] of Object.entries(input))
        await expect(page.getByTestId('string-' + name + '-input')).toHaveValue(value);
    await expect(page.getByTestId('string-result-textarea')).toHaveValue('hostname leaf-3\nhostname leaf-4');
    await open.click();
    await expect(modal).toBeVisible();
    const clear = page.getByTestId('string-history-clear-button');
    await clear.click();
    await expect(clear).toBeHidden();
    expect(await app.api('tools/strings/history')).toEqual([]);
});

test('log-settings  默认值、上下限和保存后重载', async ({ page, app }) => {
    await app.goto('settings');
    const size = page.locator('#general-log-max-size');
    const files = page.locator('#general-log-max-files');
    for (const [control, value, max] of [
        [size, '5', '1024'],
        [files, '3', '100']
    ]) {
        await expect(control).toHaveValue(value);
        await expect(control).toHaveAttribute('min', '1');
        await expect(control).toHaveAttribute('max', max);
    }
    await expect(page.getByText(/包含当前文件/)).toBeVisible();
    await size.fill('12');
    await files.fill('7');
    const saved = page.waitForResponse(r => r.url().endsWith('/logging') && r.request().method() === 'PUT');
    await page.getByRole('button', { name: '保存日志设置' }).click();
    const result = await saved;
    expect(result.status()).toBe(200);
    expect(result.request().postDataJSON()).toMatchObject({ logMaxSizeMb: 12, logMaxFiles: 7 });
    await expect(page.getByText('日志设置已保存')).toBeVisible();
    await page.reload();
    await expect(size).toHaveValue('12');
    await expect(files).toHaveValue('7');
});

for (const [field, message] of [
    ['size', '日志文件大小需为 1–1024 的整数'],
    ['files', '保留日志文件数需为 1–100 的整数']
]) {
    test('log-settings  拒绝空值 ' + field, async ({ page, app }) => {
        await app.goto('settings');
        const initial = await app.api('logging');
        const saves = [];
        page.on('request', req => {
            if (req.url().endsWith('/logging') && req.method() === 'PUT') saves.push(req.postDataJSON());
        });
        const control = page.locator('#general-log-max-' + field);
        await expect(control).toHaveValue(field === 'size' ? '5' : '3');
        await control.fill('');
        await page.getByRole('button', { name: '保存日志设置' }).click();
        await expect(page.getByText(message, { exact: true })).toBeVisible();
        expect(saves).toEqual([]);
        expect(await app.api('logging')).toEqual(initial);
        await expect(control).toBeVisible();
    });
}

test('process-resource-manager  主进程、手动刷新及两种窗口宽度', async ({ page, app }) => {
    await page.setViewportSize({ width: 1180, height: 760 });
    await app.goto('monitor/process-resource-manager');
    await expect(page.getByTestId('process-resource-manager-shell')).toBeVisible();
    const table = page.getByTestId('process-resource-table');
    await expect(table).toContainText(String(app.pid));
    await expect(table).toContainText('NetNexus Rust 服务端主进程');
    await expect(page.getByTestId('process-resource-total-memory')).toContainText(/\d+(\.\d+)? [KMG]B/);
    await expect(page.getByTestId('process-resource-system-memory')).toContainText(/%/);
    await page.getByTestId('process-resource-refresh').click();
    await expect(table).toContainText(String(app.pid));
    for (const [width, height] of [
        [1180, 760],
        [900, 600]
    ]) {
        await page.setViewportSize({ width, height });
        const root = page.getByTestId('process-resource-manager-page');
        await expect.poll(() => root.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
        expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
        await expect(table).toBeVisible();
    }
});

test('tools  共用工具视图读取本机数据', async ({ page, app }) => {
    for (const [path, title] of [
        ['packet-parser', '报文解析器'],
        ['port-monitor', '端口连接列表'],
        ['network-info', '网络信息'],
        ['tcp-ao-mac', 'TCP-AO MAC 计算器'],
        ['http-api-tester', 'HTTP API测试']
    ]) {
        await app.goto('tools/' + path);
        await expect(page.getByText(title, { exact: true }).first()).toBeVisible();
    }
});

test('ui-components  模块根路由跳转且无 Vue Router 警告', async ({ page, app }) => {
    const warnings = [];
    page.on('console', message => {
        if (message.text().includes('[Vue Router warn]')) warnings.push(message.text());
    });
    for (const name of [
        'tools',
        'bgp',
        'bmp',
        'rpki',
        'ftp',
        'snmp',
        'dhcp',
        'ntp',
        'radius',
        'hwtacacs',
        'tftp',
        'syslog'
    ]) {
        const view = name === 'tools' ? 'string-generator' : name + '-config';
        await app.goto(name);
        await expect.poll(() => new URL(page.url()).hash).toBe('#/' + name + '/' + view);
        await expect(page.locator('.nn-main-container > .content-container > .nn-container')).toBeVisible();
    }
    expect(warnings).toEqual([]);
});
