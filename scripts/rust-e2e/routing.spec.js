const { test, expect, toggle, port, host, field, lab, stop } = require('./server');
const { once } = require('node:events');
const net = require('node:net');

test('bgp  联盟 ID 检查、重复成员、保存和重载', async ({ page, app }) => {
    await app.goto('bgp/bgp-config');
    const control = id => page.getByTestId('bgp-' + id);
    const confed = control('confederation-toggle');
    const identifier = control('confederation-id-input');
    const members = control('confederation-peers-input');
    const start = control('start-button');
    const stop = control('stop-button');
    await expect(confed).toHaveAttribute('aria-checked', 'false');
    await expect(identifier).toBeHidden();
    await control('local-as-input').fill('65001');
    await control('port-input').fill(String(await port()));
    await confed.click();
    await identifier.fill('65001');
    await start.click();
    await expect(page.locator('.nn-toast')).toContainText('联盟 ID 不能与 Local AS 相同');
    await expect(stop).toBeDisabled();
    await identifier.fill('65000');
    await members.fill('65002, 65002');
    await start.click();
    await expect(page.locator('.nn-toast').filter({ hasText: '联盟成员 AS 65002 重复' })).toBeVisible();
    await expect(stop).toBeDisabled();
    await members.fill('65002, 65003 65004');
    await toggle(page, 'bgp', true);
    await expect(stop).toBeEnabled();
    await expect(confed).toBeDisabled();
    await expect(members).toBeDisabled();
    expect((await app.api('bgp/config')).config.confederation).toEqual({
        enabled: true,
        identifier: 65000,
        peers: [65002, 65003, 65004]
    });
    await page.reload();
    await expect(identifier).toHaveValue('65000');
    await expect(control('instance-table')).toContainText('Ipv4-UNC');
    await toggle(page, 'bgp', false);
});

test('bmp-source-instance-config  识别模板和 TLV 保存', async ({ page, app }) => {
    await app.goto('bmp/bmp-config');
    const control = id => page.getByTestId('bmp-source-instance-' + id);
    const template = control('template-select');
    const tlvType = control('tlv-type-input');
    const preview = control('template-preview');
    await expect(template).toContainText('H3C');
    await expect(tlvType).toHaveValue('0');
    await expect(preview).toContainText('bgp instance name:default');
    await page.getByTestId('bmp-port-input').fill(String(await port()));
    await template.click();
    await page.getByRole('option', { name: '自定义模板', exact: true }).click();
    const custom = control('custom-template-input');
    await custom.fill('process={instance};');
    await tlvType.fill('5');
    await expect(preview).toContainText('Initiation TLV 5 的值 process=default;');
    await toggle(page, 'bmp', true);
    expect((await app.api('bmp/config')).config).toMatchObject({
        sourceInstanceTemplate: 'custom',
        sourceInstanceTlvType: 5,
        sourceInstanceCustomTemplate: 'process={instance};'
    });
    await toggle(page, 'bmp', false);
    await page.reload();
    await expect(template).toContainText('自定义模板');
    await expect(tlvType).toHaveValue('5');
    await expect(custom).toHaveValue('process={instance};');
});

async function details(win, id, labels) {
    await win.getByTestId(id).first().click();
    const dialog = win.getByRole('dialog');
    await expect(dialog).toBeVisible();
    await expect(dialog).toHaveClass(/(^|\s)nn-modal(\s|$)/);
    await expect(win.locator('.nn-drawer-content:visible')).toHaveCount(0);
    for (const label of labels) await expect(dialog).toContainText(label);
    if (id.endsWith('route-detail')) {
        await expect(dialog.getByTestId('bmp-route-detail-overview')).toBeVisible();
        await dialog.getByRole('tab', { name: 'NLRI / TLV' }).click();
        await expect(dialog.getByTestId('bmp-route-detail-nlri')).toBeVisible();
        await dialog.getByRole('tab', { name: 'BGP 属性' }).click();
        await expect(dialog).toContainText(
            id === 'bmp-session-route-detail' ? '64512 → 65100 → 65200' : '65000 → 65100'
        );
    }
    await win.keyboard.press('Escape');
    await expect(dialog).toBeHidden();
}

test('bmp  会话、Loc-RIB、路由翻页、详情、统计和监控窗口生命周期', async ({ page, app }) => {
    const n = await port();
    await app.goto('bmp/bmp-config');
    await page.getByTestId('bmp-port-input').fill(String(n));
    await toggle(page, 'bmp', true);
    const child = app.peer(
        'bmp:scale',
        '--host',
        host,
        '--port',
        n,
        '--peers',
        1,
        '--routes',
        30,
        '--loc-rib-routes',
        1,
        '--families',
        'ipv4-unicast',
        '--batch',
        7,
        '--sys-name',
        'ci-router'
    );
    const row = page.getByRole('row').filter({ hasText: 'ci-router' });
    await expect(row).toContainText(host);
    const opened = page.waitForEvent('popup');
    await row.getByTestId('bmp-client-monitor-button').click();
    const w = await opened;
    await expect(w.getByTestId('bmp-client-monitor-shell')).toBeVisible();
    await expect(w.getByTestId('bmp-session-table')).toContainText('10.255.0.1');
    const sessionRoutes = w.getByTestId('bmp-session-route-detail');
    await expect(sessionRoutes).toHaveCount(25);
    await details(w, 'bmp-session-detail-button', [
        'BMP 连接',
        '在线',
        'Peer Up',
        'Global',
        '10.255.0.1',
        '64512',
        '当前 RIB 条目',
        '30'
    ]);
    await details(w, 'bmp-session-route-detail', ['路由概览', '10.0.0.0/24', 'Post-policy Adj-RIB-In', '正常']);
    await w.getByRole('button', { name: '2', exact: true }).click();
    await expect(sessionRoutes).toHaveCount(5);
    await expect(w.getByTestId('bmp-session-route-table')).toContainText('10.0.29.0/24');
    const tab = name => w.getByRole('tab', { name, exact: true }).click();
    await tab('Loc-RIB');
    await expect(w.getByTestId('bmp-loc-rib-route-table')).toContainText('10.0.30.0/24');
    await details(w, 'bmp-loc-rib-instance-detail-button', [
        '实例概览',
        'BMP 连接',
        '在线',
        'Peer Up',
        'Local RIB',
        '0.0.0.0',
        '65000',
        'global',
        'Filtered'
    ]);
    await details(w, 'bmp-loc-rib-route-detail', ['10.0.30.0/24', 'Loc-RIB', 'IPv4 单播']);
    for (const [label, id, section, value] of [
        ['会话统计', 'session', 'Post-Policy Adj-RIB-In', '30'],
        ['Loc-RIB 统计', 'loc-rib', 'Loc-RIB', '1']
    ]) {
        await tab(label);
        const panel = w.getByTestId('bmp-' + id + '-statistics-page');
        await expect(panel).toContainText(section + ' 中的路由数');
        await expect(panel).toContainText('IPv4 UNC (1/1)');
        await expect(panel.getByRole('row').filter({ hasText: '每 AFI/SAFI' })).toContainText(value);
    }
    await w.close();
    expect((await app.api('bmp/runtime')).running).toBe(true);
    expect(child.exitCode).toBeNull();
    await stop(child);
    await toggle(page, 'bmp', false);
});

test('rpki  真实 ROA、ASPA 和 Router Key，停止后客户端收到 FIN', async ({ page, app }) => {
    const n = await port();
    await app.api('rpki/router-keys', 'POST', { ski: '01'.repeat(20), asn: '65000', spki: 'aabbccdd' });
    await app.goto('rpki/rpki-config');
    await expect(page.getByText('RPKI服务器配置')).toBeVisible();
    await field(page, 0, n);
    await toggle(page, 'rpki', true);
    await app.api('rpki/roas/import', 'POST', { vrps: [{ prefix: '203.0.113.0/24', maxLength: 25, asn: 65001 }] });
    await app.api('rpki/aspas/import', 'POST', {
        aspas: [{ customerAsn: '65010', providerAsns: [65001, 65002], afiFlags: 3 }]
    });
    for (const [view, title, value] of [
        ['roa', 'RPKI ROA配置', '203.0.113.0'],
        ['router-key', 'RPKI Router Key 配置 (协议 v1+)', '65000'],
        ['aspa', 'RPKI ASPA 配置 (协议 v2)', '65010']
    ]) {
        await app.goto('rpki/rpki-' + view + '-config');
        await expect(page.getByText(title, { exact: true })).toBeVisible();
        await expect(page.getByRole('row').filter({ hasText: value }).first()).toBeVisible();
    }
    await app.goto('rpki/rpki-config');
    const client = net.createConnection(n, host);
    try {
        await once(client, 'connect');
        client.resume();
        const fin = once(client, 'end');
        await expect(page.getByRole('row').filter({ hasText: host }).first()).toBeVisible();
        await toggle(page, 'rpki', false);
        await fin;
        await expect(page.getByRole('row').filter({ hasText: host })).toHaveCount(0);
    } finally {
        client.destroy();
    }
});

test('snmp  独立启停进程和 Trap，旧路由跳转和监控窗口', async ({ page, app }) => {
    const n = await port(true);
    await app.goto('snmp/snmp-config');
    const action = id => page.getByTestId('snmp-' + id + '-button');
    const trap = page.getByPlaceholder('请输入Trap端口');
    await expect(page.locator('.shared-auth-card')).toContainText('查询与协议认证');
    await expect(action('runtime-start')).toBeEnabled();
    await expect(action('runtime-stop')).toBeDisabled();
    await trap.fill(String(n));
    await action('runtime-start').click();
    await expect(action('runtime-stop')).toBeEnabled();
    await expect(action('trap-start')).toBeEnabled();
    await action('trap-start').click();
    await expect(action('trap-stop')).toBeEnabled();
    await expect(trap).toBeDisabled();
    await app.goto('snmp/snmp-mib-compile');
    await expect(page.getByTestId('snmp-mib-import-files-button')).toBeVisible();
    await app.goto('snmp/snmp-trap');
    await expect(page).toHaveURL(/#\/snmp\/snmp-mib$/);
    const popup = page.waitForEvent('popup');
    await page.getByTestId('open-snmp-trap-monitor-window').click();
    const monitor = await popup;
    await expect(monitor.getByTestId('snmp-monitor-shell')).toBeVisible();
    await lab('snmp:trap', host, n, 0);
    const rows = monitor.getByRole('row').filter({ hasText: host });
    await expect(rows).toHaveCount(2);
    for (const version of ['v1', 'v2c']) {
        await rows
            .filter({ hasText: new RegExp(version, 'i') })
            .getByRole('button', { name: '详情' })
            .click();
        await monitor.getByRole('dialog').getByRole('tab', { name: '绑定变量' }).click();
        await expect(monitor.getByRole('dialog')).toContainText('Test SNMP' + version + ' Trap');
        await monitor.keyboard.press('Escape');
        await expect(monitor.getByRole('dialog')).toBeHidden();
    }
    await monitor.close();
    await app.goto('snmp/snmp-config');
    await action('trap-stop').click();
    await expect(action('trap-start')).toBeEnabled();
    await action('runtime-stop').click();
    await expect(action('runtime-start')).toBeEnabled();
});
