const { test, expect } = require('../../scripts/e2e-support/electron-test');
const { setupFeaturePagesE2e } = require('../../scripts/e2e-support');

const neighborId = '04020000000002:054745302f302f31';
const monitorRoute = '/#/monitor/lldp-prefixes?neighborId=' + encodeURIComponent(neighborId);

function mockLldp(id) {
    const config = JSON.parse(sessionStorage.getItem('mockLldpConfig'));
    const data = { running: false, config, neighbors: [], txCount: 0, rxCount: 0, error: '' };
    const success = () => ({ status: 'success', data: structuredClone(data) });
    const nic = { id: 'eth0', name: 'Ethernet', mac: '02:00:00:00:00:01', addresses: ['192.0.2.1'] };
    const neighbor = {
        id,
        sourceMac: '02:00:00:00:00:02',
        chassisId: '02:00:00:00:00:02',
        chassisSubtype: 4,
        portId: 'GE0/0/1',
        portSubtype: 5,
        prefixCount: 0,
        ttl: 120,
        remaining: 112,
        systemName: 'Access-SW01',
        systemDescription: 'Access Switch',
        portDescription: 'Lab uplink',
        managementAddress: '192.0.2.2',
        capabilities: ['Bridge', 'Router'],
        lastSeen: Date.now()
    };
    if (location.hash.startsWith('#/monitor/lldp-prefixes')) {
        const { systemName, chassisId, portId, sourceMac } = neighbor;
        const state = {
            running: true,
            error: '',
            linkWarning: '',
            neighbor: { id, systemName, chassisId, portId, sourceMac },
            receiver: { exceptions: [], lastUpdate: null, pendingFrames: 0, warning: '', history: [] }
        };
        // Only the main process chooses this window's neighbor. No session-control API is exposed here.
        const calls = [];
        window.lldpApi = {
            mock: true,
            calls,
            patch(updates) {
                Object.assign(state, updates);
            },
            async getNeighborPrefixes(...args) {
                calls.push(args);
                return { status: 'success', data: structuredClone(state) };
            }
        };
        return;
    }
    let pendingFrame = false;
    window.lldpApi = {
        mock: true,
        patch(state) {
            Object.assign(data, state);
        },
        async listInterfaces() {
            return { status: 'success', data: [nic] };
        },
        async getState() {
            if (pendingFrame) {
                pendingFrame = false;
                data.neighbors = [neighbor];
                data.receiver = { chassisId: neighbor.chassisId, exceptions: [], history: [] };
                data.rxCount++;
            }
            return success();
        },
        async start(config) {
            if (config.mode === 'both' && !config.systemName.trim()) {
                return { status: 'error', msg: '请填写系统名称' };
            }
            pendingFrame = true;
            data.receiver = null;
            sessionStorage.setItem('mockLldpConfig', JSON.stringify(config));
            Object.assign(data, { config, running: true, rxCount: 0, txCount: config.mode === 'both' ? 1 : 0 });
            return success();
        },
        async stop() {
            pendingFrame = false;
            data.running = false;
            data.neighbors = [];
            return success();
        },
        async clearNeighbors() {
            data.neighbors = [];
            return success();
        }
    };
}

function receivedPrefixes() {
    const chassisId = '02:00:00:00:00:02';
    const header = '0180c200000e02000000000288cc0207040200000000020408054745302f302f3106020078';
    const receivedAt = Date.now() - 500;
    const previous = ['192.0.2.0/24', '198.51.100.0/24'];
    const exceptions = ['203.0.113.0/24', '2001:db8::/32'];
    const unavailable = prefix => ({ prefix, withdraw: false });
    const prefixes = [...exceptions.map(unavailable), { prefix: previous[1], withdraw: true }];
    const peer = { chassisId, portId: 'GE0/0/1', sourceMac: chassisId, start: true };
    const lastUpdate = {
        periodic: true,
        frames: 1,
        receivedAt,
        prefixes,
        chassisId,
        portId: peer.portId,
        sourceMac: peer.sourceMac
    };
    const history = [
        {
            ...peer,
            id: 3,
            receivedAt: receivedAt + 500,
            periodic: false,
            more: true,
            prefixes: [unavailable('10.0.0.0/8')],
            outcome: 'pending',
            detail: '已收第 1 帧，等待后续分片',
            rawHex: header + 'fe0548b02d00c0fe0b48b02d010800000a0000000000'
        },
        {
            ...peer,
            id: 2,
            receivedAt,
            periodic: true,
            more: false,
            prefixes: [...prefixes, prefixes[2]],
            outcome: 'applied',
            detail: '周期核对 · 新增 2 · 移除 2',
            added: exceptions,
            removed: previous,
            rawHex:
                header +
                'fe0548b02d0081fe0b48b02d01180000cb007100' +
                'fe1748b02d0220000020010db8000000000000000000000000fe0b48b02d01180080c6336400' +
                'fe0b48b02d01180080c63364000000'
        },
        {
            ...peer,
            id: 1,
            receivedAt: receivedAt - 30000,
            periodic: false,
            more: false,
            prefixes: previous.map(unavailable),
            outcome: 'applied',
            detail: '即时更新 · 新增 2 · 移除 0',
            added: previous,
            rawHex: header + 'fe0548b02d0080fe0b48b02d01180000c0000200fe0b48b02d01180000c63364000000'
        }
    ];
    return { chassisId, exceptions, pendingFrames: 1, warning: '', lastUpdate, history };
}

test.describe('LLDP', () => {
    let harness;
    test.beforeEach(async ({ page }) => {
        harness = await setupFeaturePagesE2e(page);
        await page.addInitScript(mockLldp, neighborId);
        await page.setViewportSize({ width: 1440, height: 900 });
    });
    test.afterEach(async () => {
        await harness.cleanup();
    });

    test('listens by default and shows the latest direct neighbor until cleared', async ({ page }) => {
        await page.goto('/#/ntp');
        expect(await page.evaluate(() => window.lldpApi.mock)).toBe(true);
        await page.locator('.main-menu').getByRole('menuitem', { name: 'LLDP' }).click();
        await expect(page).toHaveURL(/#\/lldp\/lldp-config$/u);
        await page.getByRole('button', { name: '开始发现' }).click();
        await expect(page.getByText('Access-SW01')).toBeVisible();
        await expect(page.getByText('接收 1 帧 · 发送 0 帧')).toBeVisible();
        await expect(page.getByText(/NVIDIA 前缀例外/)).toHaveCount(0);
        await page.getByRole('button', { name: '详情' }).click();
        const dialog = page.getByRole('dialog', { name: 'LLDP 邻居详情' });
        await expect(dialog.getByText('Lab uplink')).toBeVisible();
        await page.keyboard.press('Escape');
        await expect(dialog).toBeHidden();
        await page.getByRole('button', { name: '清空邻居' }).click();
        await expect(page.getByText('Access-SW01')).toHaveCount(0);
        await page.getByRole('button', { name: '停止' }).click();
        await expect(page.getByRole('button', { name: '开始发现' })).toBeEnabled();
        await page.reload();
        await page.getByText('模拟设备并发现', { exact: true }).click();
        await expect(page.getByLabel('端口 ID')).toHaveValue('Ethernet');
    });

    test('recovers from unavailable interfaces and derives identity from the selected adapter', async ({ page }) => {
        await page.goto('/#/lldp');
        expect(await page.evaluate(() => window.lldpApi.mock)).toBe(true);
        const refresh = page.getByRole('button', { name: '刷新网卡' });
        await expect(refresh).toBeEnabled();
        await page.evaluate(() => {
            const adapters = [
                { id: 'eth0', name: 'Ethernet', mac: '02:00:00:00:00:01', addresses: [] },
                { id: 'eth1', name: 'Ethernet2', mac: '02:00:00:00:00:10', addresses: [] }
            ];
            let retry = false;
            window.lldpApi.listInterfaces = async () => {
                if (retry) return { status: 'success', data: adapters };
                retry = true;
                return { status: 'error', msg: '网卡不可用' };
            };
        });
        await refresh.click();
        await expect(page.getByText('网卡不可用')).toBeVisible();
        await expect(page.getByRole('button', { name: '开始发现' })).toBeDisabled();
        await refresh.click();
        await page.getByLabel('本地网卡').click();
        await page.getByRole('option', { name: /Ethernet2/ }).click();
        await page.getByText('模拟设备并发现', { exact: true }).click();
        await expect(page.getByLabel('机箱 ID')).toHaveValue('02:00:00:00:00:10');
        await expect(page.getByLabel('端口 ID')).toHaveValue('Ethernet2');
    });

    test('advertises only with explicit simulation settings and keeps state when navigating', async ({ page }) => {
        await page.goto('/#/lldp');
        expect(await page.evaluate(() => window.lldpApi.mock)).toBe(true);
        await page.getByText('模拟设备并发现', { exact: true }).click();
        await expect(page.getByLabel('机箱 ID')).toHaveValue('02:00:00:00:00:01');
        await expect(page.getByLabel('端口 ID')).toHaveValue('Ethernet');
        await page.getByLabel('系统名称').fill('');
        await page.getByRole('button', { name: '启动模拟' }).click();
        await expect(page.getByText('请填写系统名称')).toBeVisible();
        await page.getByLabel('系统名称').fill('NetNexus-Lab');
        await page.getByLabel('管理地址').fill('192.0.2.1');
        await page.getByLabel('端口描述').fill('Access-SW01 GE0/0/1');
        await page.getByLabel('系统描述').fill('LLDP test station');
        await page.getByRole('button', { name: '启动模拟' }).click();
        await expect(page.getByText('接收 1 帧 · 发送 1 帧')).toBeVisible();
        await expect(page.getByLabel('系统名称')).toBeDisabled();
        const request = await page.evaluate(() => JSON.parse(sessionStorage.getItem('mockLldpConfig')));
        expect(request).toMatchObject({
            mode: 'both',
            interfaceId: 'eth0',
            systemName: 'NetNexus-Lab',
            managementAddress: '192.0.2.1',
            interval: 30,
            ttl: 120
        });
        await page.locator('.main-menu').getByRole('menuitem', { name: 'NTP' }).click();
        await expect(page.getByText('NTP服务器配置', { exact: true })).toBeVisible();
        await page.locator('.main-menu').getByRole('menuitem', { name: 'LLDP' }).click();
        await expect(page.getByText('Access-SW01')).toBeVisible();
        await expect(page.getByLabel('系统名称')).toHaveValue('NetNexus-Lab');
        await page.getByRole('button', { name: '停止' }).click();
        await expect(page.getByLabel('系统名称')).toBeEnabled();
    });

    test('shows NVIDIA frame flags, explicit and implicit changes and the raw frame', async ({ page }) => {
        await page.goto('/#/lldp');
        expect(await page.evaluate(() => window.lldpApi.mock)).toBe(true);
        await page.getByRole('button', { name: '开始发现' }).click();
        await expect(page.getByText('Access-SW01')).toBeVisible();
        const receiver = receivedPrefixes();
        await page.evaluate(receiver => {
            window.lldpApi.patch({ receiver, rxCount: 3 });
            Object.defineProperty(navigator, 'clipboard', { value: { writeText: hex => (window.copiedHex = hex) } });
        }, receiver);
        await expect(page.getByText('重组中 · 已收 1 帧')).toBeVisible();
        const exceptions = page.getByLabel('接收的不可达前缀');
        await expect(exceptions).toContainText('203.0.113.0/24');
        await expect(exceptions).toContainText('2001:db8::/32');
        await expect(exceptions).not.toContainText('10.0.0.0/8');
        await expect(page.getByText('S=1 M=1')).toBeVisible();
        await expect(page.getByText(/最近完成 \d\d:\d\d:\d\d\.\d{3}/)).toBeVisible();
        await expect(page.getByText('W=0 · 10.0.0.0/8')).toBeVisible();
        await page.getByRole('button', { name: '完整更新' }).click();
        const update = page.getByRole('dialog', { name: 'NVIDIA 完整更新' });
        await expect(update.getByText('端口 ID GE0/0/1')).toBeVisible();
        await expect(update.getByText('源 MAC ' + receiver.chassisId)).toBeVisible();
        await expect(update.getByText('W=1 · 恢复可达')).toBeVisible();
        await expect(update.getByText('W=0 · 不可达')).toHaveCount(2);
        await page.keyboard.press('Escape');
        await expect(update).toBeHidden();
        await page.getByRole('button', { name: '清空邻居' }).click();
        await expect(page.getByText('Access-SW01')).toHaveCount(0);
        await expect(exceptions).toContainText('203.0.113.0/24');
        await page.getByRole('button', { name: '停止' }).click();
        await expect(page.getByText('上次接收')).toBeVisible();
        await page.getByRole('button', { name: '查看' }).nth(1).click();
        const frame = page.getByRole('dialog', { name: 'NVIDIA 接收详情' });
        await expect(frame.getByText('端口 ID GE0/0/1')).toBeVisible();
        await expect(frame.getByText('W=1 · 恢复可达')).toHaveCount(2);
        await expect(frame.getByText('移除例外（2）')).toBeVisible();
        await expect(frame.getByText(/192\.0\.2\.0\/24/)).toBeVisible();
        await expect(frame.getByText(receiver.history[1].rawHex)).toBeVisible();
        await frame.getByRole('button', { name: '复制 HEX' }).click();
        expect(await page.evaluate(() => window.copiedHex)).toBe(receiver.history[1].rawHex);
    });

    test('requests the selected port monitor even for neighbors with zero prefixes', async ({ page }) => {
        await page.goto('/#/lldp');
        expect(await page.evaluate(() => window.lldpApi.mock)).toBe(true);
        await page.getByRole('button', { name: '开始发现' }).click();
        await expect(page.getByText('Access-SW01')).toBeVisible();
        const otherId = '04020000000002:054745302f302f32';
        await page.evaluate(
            async ({ id, receiver }) => {
                const { data } = await window.lldpApi.getState();
                const [first] = data.neighbors;
                window.lldpApi.patch({
                    receiver,
                    rxCount: 4,
                    neighbors: [
                        { ...first, prefixCount: receiver.exceptions.length },
                        { ...first, id, portId: 'GE0/0/2' }
                    ]
                });
            },
            { id: otherId, receiver: receivedPrefixes() }
        );
        await expect(page.getByText('重组中 · 已收 1 帧')).toBeVisible();
        await expect(page.getByRole('tab', { name: '不可达前缀' })).toHaveCount(0);
        await expect(page.getByRole('link', { name: '查看全部不可达前缀' })).toHaveCount(0);
        await page
            .getByRole('row')
            .filter({ hasText: 'GE0/0/2' })
            .getByRole('button', { name: '不可达前缀（0）' })
            .click();
        await page
            .getByRole('row')
            .filter({ hasText: 'GE0/0/1' })
            .getByRole('button', { name: '不可达前缀（2）' })
            .click();
        await expect
            .poll(() => page.evaluate(() => window.__featureMonitorRequestDetails))
            .toEqual([
                { monitorId: 'lldp-prefixes', options: { neighborId: otherId } },
                { monitorId: 'lldp-prefixes', options: { neighborId } }
            ]);
        await expect(page).toHaveURL(/#\/lldp\/lldp-config$/u);
        await expect(page.getByRole('button', { name: '停止' })).toBeEnabled();
    });

    test('queries and copies committed prefixes for one neighbor across pages and updates', async ({ page }) => {
        await page.setViewportSize({ width: 1040, height: 800 });
        await page.goto(monitorRoute);
        expect(await page.evaluate(() => window.lldpApi.mock)).toBe(true);
        const shell = page.getByTestId('lldp-prefixes-monitor-shell');
        await expect(shell).toBeVisible();
        await expect(shell).toContainText('系统名称 Access-SW01');
        await expect(shell).toContainText('机箱 ID 02:00:00:00:00:02');
        await expect(shell).toContainText('端口 ID GE0/0/1');
        await expect(page).toHaveTitle(/LLDP 不可达前缀.*Access-SW01.*GE0\/0\/1/);
        await expect(shell).toContainText('等待该邻居发送完整的 NVIDIA 前缀更新');
        await expect(page.getByRole('button', { name: /开始发现|启动模拟|停止|清空邻居/ })).toHaveCount(0);
        const receiver = receivedPrefixes();
        // Committed entries from earlier updates must remain queryable, even after history rolls over.
        receiver.exceptions.push(...Array.from({ length: 23 }, (_, i) => '172.16.' + i + '.0/24'));
        await page.evaluate(receiver => {
            window.lldpApi.patch({ receiver });
            Object.defineProperty(navigator, 'clipboard', { value: { writeText: text => (window.copiedText = text) } });
        }, receiver);
        const table = page.getByLabel('不可达前缀列表');
        const search = page.getByLabel('查询不可达前缀');
        await expect(page.getByText('匹配 25 条')).toBeVisible();
        await expect(page.getByText(/已收 1 帧，重组完成后更新列表/)).toBeVisible();
        const entries = table.locator('tbody code');
        await expect(entries).toHaveText(receiver.exceptions.slice(0, 20));
        await expect(table.getByText(/起始地址|结束地址/)).toHaveCount(0);
        await expect(table).toContainText('203.0.113.0/24');
        await expect(table).not.toContainText('10.0.0.0/8');
        await page.getByRole('button', { name: '复制查询结果' }).click();
        expect(await page.evaluate(() => window.copiedText.split('\n'))).toEqual(receiver.exceptions);
        const next = table.getByRole('button', { name: '2', exact: true });
        await expect(next).toBeInViewport();
        await next.click();
        await expect(entries).toHaveText(receiver.exceptions.slice(20));
        await expect(table).toContainText('172.16.22.0/24');
        await search.fill('172.16.1.');
        await expect(page.getByText('匹配 1 条')).toBeVisible();
        await expect(table).toContainText('172.16.1.0/24');
        await search.fill('172.16.22.99');
        await expect(table).toContainText('172.16.22.0/24');
        await page.getByText('IPv6（1）', { exact: true }).click();
        await expect(table).toContainText('没有匹配的前缀');
        await search.fill('2001:DB8:12::5');
        await expect(table).toContainText('2001:db8::/32');
        await expect(entries).toHaveText(['2001:db8::/32']);
        await table.getByRole('button', { name: '复制', exact: true }).click();
        expect(await page.evaluate(() => window.copiedText)).toBe('2001:db8::/32');
        await page.getByText('全部（25）', { exact: true }).click();
        await search.fill('');
        await page.evaluate(receiver => window.lldpApi.patch({ receiver }), {
            ...receiver,
            pendingFrames: 0,
            exceptions: [
                '10.0.0.0/8',
                '10.8.0.0/16',
                '172.16.22.0/24',
                '203.0.113.0/24',
                '2001:db8::/32',
                '2001:db8:1::/48'
            ]
        });
        await expect(page.getByText('匹配 6 条')).toBeVisible();
        await search.fill('/16');
        await expect(entries).toHaveText(['10.8.0.0/16']);
        await search.fill('2001:0db8:0001:0000:0000:0000:0000:0000/48');
        await expect(page.getByText('匹配 1 条')).toBeVisible();
        await expect(table).toContainText('2001:db8:1::/48');
        await search.fill('10.8.1.2');
        await expect(page.getByText('匹配 2 条')).toBeVisible();
        await expect(entries).toHaveText(['10.0.0.0/8', '10.8.0.0/16']);
        await page.getByRole('button', { name: '复制查询结果' }).click();
        expect(await page.evaluate(() => window.copiedText)).toBe('10.0.0.0/8\n10.8.0.0/16');
        await page.evaluate(() => window.lldpApi.patch({ running: false }));
        await expect(page.getByText('上次接收')).toBeVisible();
        await expect(search).toHaveValue('10.8.1.2');
        await expect(table).toContainText('10.8.0.0/16');
        const calls = await page.evaluate(() => window.lldpApi.calls);
        expect(calls.length).toBeGreaterThan(1);
        expect(calls.every(args => args.length === 0)).toBe(true);
    });

    test('shows why a monitored neighbor expired and removes its prefixes and pending state', async ({ page }) => {
        await page.goto(monitorRoute);
        expect(await page.evaluate(() => window.lldpApi.mock)).toBe(true);
        const receiver = receivedPrefixes();
        await page.evaluate(receiver => window.lldpApi.patch({ receiver }), receiver);
        const table = page.getByLabel('不可达前缀列表');
        const entries = table.locator('tbody code');
        await expect(entries).toHaveText(receiver.exceptions);
        const reset = {
            id: 4,
            receivedAt: Date.now(),
            outcome: 'reset',
            detail: '邻居 TTL 到期，移除 2 条不可达前缀',
            chassisId: receiver.chassisId,
            portId: 'GE0/0/1',
            prefixes: [],
            removed: receiver.exceptions
        };
        await page.evaluate(
            reset =>
                window.lldpApi.patch({
                    neighbor: null,
                    receiver: { exceptions: [], pendingFrames: 0, lastUpdate: null, history: [reset], warning: '' }
                }),
            reset
        );
        await expect(table).toContainText('邻居 TTL 到期');
        await expect(table).toContainText('GE0/0/1');
        await expect(table).toContainText('该邻居没有不可达前缀。');
        await expect(page.getByText('邻居已离线')).toBeVisible();
        await expect(page.getByText('系统名称 Access-SW01')).toBeVisible();
        await expect(entries).toHaveCount(0);
        await expect(page.getByText(/重组完成后更新列表|最近完整更新/)).toHaveCount(0);
        await expect(page.getByRole('button', { name: '复制查询结果' })).toBeDisabled();
        // A standard LLDP advertisement brings the same port back before a new NVIDIA update.
        await page.evaluate(neighbor => window.lldpApi.patch({ neighbor }), {
            id: neighborId,
            systemName: 'Access-SW01',
            chassisId: reset.chassisId,
            portId: reset.portId
        });
        await expect(table).toContainText('等待该邻居发送完整的 NVIDIA 前缀更新');
        await expect(table).not.toContainText('邻居 TTL 到期');
        await expect(entries).toHaveCount(0);
        await page.evaluate(receiver => window.lldpApi.patch({ receiver }), receiver);
        await expect(entries).toHaveText(receiver.exceptions);
    });

    test('follows neighbor TTL expiry and shutdown after clearing the neighbor display', async ({ page }) => {
        await page.goto('/#/lldp');
        expect(await page.evaluate(() => window.lldpApi.mock)).toBe(true);
        await page.getByRole('button', { name: '开始发现' }).click();
        await expect(page.getByText('Access-SW01')).toBeVisible();
        const receiver = receivedPrefixes();
        const otherPrefix = '198.18.0.0/15';
        const show = state => page.evaluate(receiver => window.lldpApi.patch({ receiver }), state);
        await show({ ...receiver, exceptions: [...receiver.exceptions, otherPrefix] });
        await expect(page.getByText('重组中 · 已收 1 帧')).toBeVisible();
        await page.getByRole('button', { name: '清空邻居' }).click();
        const entries = page.getByLabel('接收的不可达前缀');
        await expect(entries).toContainText(otherPrefix);
        await expect(entries).toContainText('203.0.113.0/24');

        const expired = {
            id: 4,
            receivedAt: Date.now(),
            outcome: 'reset',
            detail: '邻居 TTL 到期，移除 2 条不可达前缀',
            chassisId: receiver.chassisId,
            portId: 'GE0/0/1',
            prefixes: [],
            removed: receiver.exceptions
        };
        await show({
            exceptions: [otherPrefix],
            chassisId: receiver.chassisId,
            lastUpdate: {
                ...receiver.lastUpdate,
                portId: 'GE0/0/2',
                receivedAt: receiver.lastUpdate.receivedAt - 10000,
                prefixes: [{ prefix: otherPrefix, withdraw: false }]
            },
            history: [expired, ...receiver.history]
        });
        await expect(entries).not.toContainText('203.0.113.0/24');
        await expect(entries).toContainText(otherPrefix);
        await expect(page.getByText(/重组中/)).toHaveCount(0);
        await expect(page.getByRole('button', { name: '完整更新' })).toBeVisible();
        const shutdown = {
            ...expired,
            id: 5,
            receivedAt: Date.now(),
            detail: '收到 TTL=0 关闭通告，移除 1 条不可达前缀',
            portId: 'GE0/0/2',
            removed: [otherPrefix],
            rawHex: '0180c200000e02000000000288cc0207040200000000020408054745302f302f32060200000000'
        };
        await show({ exceptions: [], history: [shutdown, expired, ...receiver.history] });
        await expect(entries).toHaveCount(0);
        await expect(page.getByText('当前链路没有不可达前缀。')).toBeVisible();
        await expect(page.getByRole('button', { name: '完整更新' })).toHaveCount(0);
        const view = page.getByRole('button', { name: '查看' });
        const frame = page.getByRole('dialog', { name: 'NVIDIA 接收详情' });
        await view.first().click();
        await expect(frame).toContainText('收到 TTL=0');
        await expect(frame).toContainText('GE0/0/2');
        await expect(frame.getByText(shutdown.rawHex)).toBeVisible();
        await expect(frame.getByText(otherPrefix)).toBeVisible();
        await page.keyboard.press('Escape');
        await expect(frame).toBeHidden();
        await view.nth(1).click();
        await expect(frame.getByText('邻居 TTL 到期')).toBeVisible();
        await expect(frame.getByText('移除例外（2）')).toBeVisible();
        await expect(frame.getByText('复制 HEX')).toHaveCount(0);
    });

    test('shows link resets and reassembly diagnostics without inventing frame flags', async ({ page }) => {
        await page.goto('/#/lldp');
        expect(await page.evaluate(() => window.lldpApi.mock)).toBe(true);
        await page.getByRole('button', { name: '开始发现' }).click();
        await expect(page.getByText('Access-SW01')).toBeVisible();
        const receiver = receivedPrefixes();
        const warning = '前缀更新重组超时';
        const event = { id: 4, receivedAt: Date.now(), outcome: 'timeout', detail: warning, prefixes: [] };
        receiver.history.unshift(event);
        await page.evaluate(receiver => window.lldpApi.patch({ receiver }), { ...receiver, pendingFrames: 0, warning });
        await expect(page.getByText('超时', { exact: true })).toBeVisible();
        await expect(page.getByLabel('接收的不可达前缀')).toContainText('2001:db8::/32');
        const reset = { ...event, id: 5, outcome: 'reset', detail: '链路断开，清除原邻居例外' };
        await page.evaluate(
            history =>
                window.lldpApi.patch({
                    linkWarning: '网卡链路已断开',
                    receiver: { history, exceptions: [] }
                }),
            [reset, ...receiver.history]
        );
        await expect(page.getByText('网卡链路已断开')).toBeVisible();
        await expect(page.getByText('当前链路没有不可达前缀。')).toBeVisible();
        await page.getByRole('button', { name: '查看' }).first().click();
        const frame = page.getByRole('dialog', { name: 'NVIDIA 接收详情' });
        await expect(frame.getByText(reset.detail)).toBeVisible();
        await expect(frame.getByText(/S=|M=|复制 HEX/)).toHaveCount(0);
    });
});
