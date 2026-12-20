const fs = require('node:fs/promises');
const path = require('node:path');
const http2 = require('node:http2');
const { once } = require('node:events');
const { test, expect, host, port } = require('./server');

async function start(app) {
    expect(await app.api('grpc/runtime', 'PUT', {})).toMatchObject({ running: true, serverRunning: false });
    const filePaths = ['gnmi.proto', 'huawei-grpc-dialout.proto', 'huawei-telemetry.proto'];
    const files = {};
    for (const file of filePaths) {
        files[file] = await fs.readFile(path.join(__dirname, '../../resources/grpc/protos', file), 'utf8');
    }
    const state = await app.api('grpc/proto/compile', 'POST', { revision: 0, filePaths, files, includeDirs: [] });
    expect(state.compiled).toBe(true);
}

const methodNode = (page, name) =>
    page
        .getByRole('treeitem')
        .filter({ has: page.getByText(name, { exact: true }) })
        .first();

// The workspace uses the real Rust worker. Its peer only speaks the HTTP/2
// wire protocol, so requests, headers and stream half-closes are observable.
async function withDevice(app, page, run) {
    await start(app);
    const listener = http2.createServer();
    const sessions = new Set();
    const observed = [];
    listener.on('session', session => {
        sessions.add(session);
        session.on('close', () => sessions.delete(session));
    });
    listener.on('stream', (stream, headers) => {
        observed.push(headers);
        stream.respond(
            { ':status': 200, 'content-type': 'application/grpc', 'x-e2e': 'mock' },
            { waitForTrailers: true }
        );
        stream.on('wantTrailers', () => stream.sendTrailers({ 'grpc-status': '0', 'x-complete': 'yes' }));
        let input = Buffer.alloc(0);
        stream.on('data', bytes => {
            input = Buffer.concat([input, bytes]);
            while (input.length >= 5 && input.length >= 5 + input.readUInt32BE(1)) {
                // An empty protobuf message is a valid gNMI GetResponse and SubscribeResponse.
                input = input.subarray(5 + input.readUInt32BE(1));
                stream.write(Buffer.alloc(5));
            }
        });
        stream.on('end', () => stream.end());
    });
    listener.listen(0, host);
    await once(listener, 'listening');
    try {
        const target = host + ':' + listener.address().port;
        // These are the original browser fixture's request values. The
        // compiler's separate minimal template contract uses null scalars.
        await app.api('grpc/client/config', 'PUT', {
            revision: 0,
            target,
            requestTexts: {
                'gnmi.gNMI.Get': JSON.stringify(
                    { path: [{ elem: [{ name: '' }] }], type: 'ALL', encoding: 'JSON' },
                    null,
                    4
                ),
                'gnmi.gNMI.Subscribe': '{}'
            }
        });
        await app.goto('grpc/grpc-workspace');
        await expect(page.locator('.url-target')).toHaveValue(target);
        await run(observed);
    } finally {
        for (const session of sessions) session.destroy();
        await new Promise(resolve => listener.close(resolve));
    }
}

test('gRPC workspace invokes Get and persists metadata, replies and history', async ({ app, page }) => {
    await withDevice(app, page, async observed => {
        await expect(page.getByText('在左侧选择方法').first()).toBeVisible();
        await methodNode(page, 'Get').click();
        await expect(page.locator('.url-method .method-path')).toHaveText('/gnmi.gNMI/Get');
        await expect(page.locator('.tab-editor textarea').first()).toHaveValue(/"encoding": "JSON"/);
        await page
            .getByRole('tab', { name: /Metadata/ })
            .first()
            .click();
        await page.getByRole('button', { name: '添加' }).click();
        await page.getByPlaceholder('如 username').fill('username');
        await page.getByPlaceholder('value').fill('admin');
        await page.getByRole('tab', { name: /消息/ }).click();
        await page.getByRole('button', { name: '调用' }).click();
        await expect(page.locator('.status-bar .status-code')).toHaveText('OK (0)');
        expect(observed).toMatchObject([{ ':path': '/gnmi.gNMI/Get', username: 'admin' }]);
        const calls = await app.api('grpc/client/calls');
        expect(calls.total).toBe(1);
        expect(calls.list[0]).toMatchObject({ requests: 1, responses: 1, statusCode: 0, statusName: 'OK' });
        await expect(page.locator('.status-bar')).toContainText(calls.list[0].durationMs + ' ms');
        await expect(page.locator('.timeline-item')).toHaveCount(2);
        await expect(page.locator('.timeline-dir').nth(0)).toHaveText('请求');
        await expect(page.locator('.timeline-dir').nth(1)).toHaveText('响应');
        await expect(page.locator('.timeline-detail')).toHaveCount(1);
        await page
            .getByRole('tab', { name: /^Metadata/ })
            .nth(1)
            .click();
        await expect(page.locator('.kv-table:visible')).toContainText('x-e2e');
        await page.getByRole('tab', { name: /Trailers/ }).click();
        await expect(page.locator('.kv-table:visible')).toContainText('grpc-status');
        await expect(page.locator('.kv-table:visible')).toContainText('x-complete');
        await page.getByText('历史', { exact: true }).click();
        await expect(page.locator('.history-item')).toHaveCount(1);
        await expect(page.locator('.history-item')).toContainText('gnmi.gNMI.Get');
        await expect(page.locator('.history-item')).toContainText('OK (0)');
        const saved = await app.api('grpc/client/config');
        expect(saved.method).toBe('gnmi.gNMI.Get');
        expect(saved.metadata).toEqual([{ enabled: true, key: 'username', value: 'admin' }]);
        expect(saved.requestTexts['gnmi.gNMI.Get']).toContain('"encoding": "JSON"');
        await page.getByRole('tab', { name: /响应/ }).click();
        await expect(page.locator('.nn-toast-error')).toHaveCount(0);
    });
});

test('gRPC workspace sends and half-closes a gNMI Subscribe stream', async ({ app, page }) => {
    await withDevice(app, page, async observed => {
        await methodNode(page, 'Subscribe').click();
        await expect(page.locator('.url-method .method-path')).toHaveText('/gnmi.gNMI/Subscribe');
        await page.getByRole('button', { name: '调用' }).click();
        await expect(page.locator('.status-bar .status-code')).toHaveText('进行中');
        const actions = page.locator('.workspace-actions');
        const send = actions.getByRole('button', { name: '发送', exact: true });
        await expect(send).toBeVisible();
        await send.click();
        await expect(page.locator('.timeline-item')).toHaveCount(2);
        expect(observed[0][':path']).toBe('/gnmi.gNMI/Subscribe');
        await actions.getByRole('button', { name: '结束发送' }).click();
        await expect(page.locator('.status-bar .status-code')).toHaveText('OK (0)');
        await expect(page.getByRole('button', { name: '调用' })).toBeVisible();
    });
});

test('gRPC workspace serves a Huawei stream, receives telemetry and sends a reply', async ({ app, page }) => {
    await start(app);
    await app.goto('grpc/grpc-workspace');
    await page.getByText('服务器 · 上报').click();
    await expect(page.getByText('在左侧勾选要托管的服务')).toBeVisible();
    const service = methodNode(page, 'huawei_dialout.gRPCDataservice');
    await service.locator('.nn-checkbox').click();
    await expect(page.locator('.url-method')).toContainText('1 个服务待托管');
    const selected = await port();
    await page.getByLabel('监听地址').fill(host);
    await expect(page.getByLabel('监听端口')).toHaveValue('57400');
    await page.getByLabel('监听端口').fill(String(selected));
    await page.getByRole('button', { name: '启动服务器' }).click();
    await expect(page.locator('.url-method')).toContainText('监听中 :' + selected);
    const client = http2.connect('http://' + host + ':' + selected);
    try {
        await once(client, 'connect');
        const peer = host + ':' + client.socket.localPort;
        const stream = client.request({
            ':method': 'POST',
            ':path': '/huawei_dialout.gRPCDataservice/dataPublish',
            'content-type': 'application/grpc',
            te: 'trailers'
        });
        // serviceArgs.ReqId = 7, prefixed with the uncompressed gRPC frame header.
        stream.write(Buffer.from([0, 0, 0, 0, 2, 8, 7]));
        await expect(page.locator('.stream-item')).toHaveCount(1);
        await expect(page.locator('.stream-item')).toContainText(peer);
        await page.locator('.stream-item').click();
        await expect(page.locator('.status-bar')).toContainText(peer);
        await expect(page.locator('.timeline-item')).toHaveCount(1);
        await page.getByRole('button', { name: '模板' }).click();
        const downlink = once(stream, 'data', { signal: AbortSignal.timeout(10000) });
        await page.getByRole('button', { name: '下发' }).click();
        await expect(page.locator('.timeline-item')).toHaveCount(2);
        await expect(page.locator('.stream-item')).toContainText('↑1');
        const [frame] = await downlink;
        expect(frame.readUInt32BE(1)).toBe(frame.length - 5);
        await page.getByRole('button', { name: '停止服务器' }).click();
        await expect(page.getByRole('button', { name: '启动服务器' })).toBeVisible();
        await expect(page.locator('.nn-toast-error')).toHaveCount(0);
    } finally {
        client.destroy();
    }
});

// Covers test/ci/grpc_app_runtime.js against the supervised child process.
test('gRPC runtime starts explicitly, reuses one PID and reports clean and unexpected shutdowns', async ({
    app,
    page
}) => {
    const frames = [];
    page.on('websocket', socket =>
        socket.on('framereceived', ({ payload }) => {
            const frame = JSON.parse(payload);
            if (frame.type.startsWith('grpc:')) frames.push(frame);
        })
    );
    await page.reload();
    await expect(page.getByTestId('connection-status')).toHaveText('实时连接正常');
    const pids = async () =>
        (await app.api('processes')).processes.filter(p => p.displayName === 'gRPC').map(p => p.pid);
    const reject = async (path, method, data) => {
        const token = await page.evaluate(() => sessionStorage.getItem('netnexus.session'));
        const response = await page.request.fetch(app.origin + '/api/v2/grpc/' + path, {
            method,
            headers: { Origin: app.origin, Authorization: 'Bearer ' + token },
            data
        });
        const body = await response.json();
        expect(body.status).toBe('error');
        expect(body.msg).toContain('未启动');
    };
    const stopped = async () => {
        await expect.poll(pids).toEqual([]);
        expect(await app.api('grpc/runtime')).toMatchObject({ running: false, serverRunning: false });
        await expect.poll(() => frames.some(f => f.type === 'grpc:runtimeChanged' && !f.data.running)).toBe(true);
        await expect
            .poll(() => frames.some(f => f.type === 'grpc:event' && f.data.data?.status === 'stopped'))
            .toBe(true);
    };
    expect((await app.api('grpc/runtime')).running).toBe(false);
    await reject('proto/compile', 'POST', { filePaths: ['test.proto'] });
    await reject('proto/template', 'POST', { typeName: 'gnmi.GetRequest' });
    expect(await pids()).toEqual([]);
    await start(app);
    await expect.poll(() => frames.some(f => f.type === 'grpc:runtimeChanged' && f.data.running)).toBe(true);
    const first = await pids();
    expect(first).toHaveLength(1);
    expect(first[0]).not.toBe(app.pid);
    expect((await app.api('grpc/runtime', 'PUT', {})).running).toBe(true);
    expect(await pids()).toEqual(first);
    const launch = async () => {
        const server = await app.api('grpc/server/start', 'POST', {
            host,
            port: 0,
            services: ['huawei_dialout.gRPCDataservice']
        });
        expect(server.status).toBe('running');
        expect((await app.api('grpc/runtime')).serverRunning).toBe(true);
        frames.length = 0;
    };
    await launch();
    expect((await app.api('grpc/runtime', 'DELETE')).running).toBe(false);
    await stopped();
    await reject('runtime', 'DELETE');
    const offline = await app.api('grpc/proto/config');
    expect(offline.compiled).toBe(false);
    expect(offline.filePaths).toEqual(['gnmi.proto', 'huawei-grpc-dialout.proto', 'huawei-telemetry.proto']);
    expect((await app.api('grpc/runtime', 'PUT', {})).running).toBe(true);
    const restored = await app.api('grpc/proto/config');
    expect(restored).toMatchObject({ compiled: true, cacheHit: true, filePaths: offline.filePaths });
    await launch();
    const second = await pids();
    expect(second).toHaveLength(1);
    expect(second[0]).not.toBe(first[0]);
    expect(second[0]).not.toBe(app.pid);
    expect(second[0]).toBeGreaterThan(1);
    // The metrics endpoint belongs to this test's dedicated temporary instance.
    process.kill(second[0], 'SIGKILL');
    await stopped();
});
