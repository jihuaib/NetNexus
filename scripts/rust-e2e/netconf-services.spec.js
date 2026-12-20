const { test, expect } = require('./server');
const { connectDevice } = require('./netconf');

const model = 'urn:netnexus:params:xml:ns:yang:mock-device';
const base = 'urn:ietf:params:xml:ns:netconf:base:1.0';

// Bind all operations to the profile that completed the SSH handshake. Negative
// cases need the API error envelope which the success-only fixture unwraps.
async function connected(app, page) {
    const profileId = await connectDevice(app);
    const post = (path, data = {}) => app.api('netconf/' + path, 'POST', { profileId, ...data });
    const operation = (operation, options) => post('operations', { operation, ...options });
    const rejected = async (path, data) => {
        const token = await page.evaluate(() => sessionStorage.getItem('netnexus.session'));
        const res = await page.request.post(app.origin + '/api/v2/netconf/' + path, {
            headers: { Origin: app.origin, Authorization: 'Bearer ' + token },
            data: { profileId, ...data }
        });
        const body = await res.json();
        expect(res.status()).toBe(200);
        expect(body.status).toBe('error');
        return body;
    };
    return { profileId, post, operation, rejected };
}

test('NETCONF hello, capability discovery, device inventory and compiled dependency closure', async ({ app, page }) => {
    const { profileId, post } = await connected(app, page);
    const session = await post('session');
    expect(session).toMatchObject({
        connected: true,
        profileId,
        baseVersion: '1.1',
        supportsInterleave: true,
        supportsNotification: true,
        supportsSubscribedNotifications: true,
        supportsYangPush: true
    });
    expect(session.sessionId).toMatch(/^[1-9]\d*$/);
    expect(session.serverCapabilities).toContain('urn:ietf:params:netconf:base:1.1');
    expect(session.capabilitySupport).toMatchObject({
        encodeXml: true,
        modernNotifications: true,
        rfc8640: true,
        subscribedNotificationFeatures: ['encode-xml', 'subtree', 'xpath'],
        yangPushFeatures: ['on-change']
    });
    const inventory = await post('modules/discover');
    expect(inventory).toMatchObject({
        source: 'rfc8525',
        contentId: 'netnexus-mock-1',
        schemas: [{ name: 'netnexus-mock-schema', moduleSets: ['netnexus-mock'] }]
    });
    expect(inventory.datastores.map(item => item.name).sort()).toEqual(['ds:candidate', 'ds:running', 'ds:startup']);
    expect(inventory.modules.find(item => item.name === 'netnexus-mock-device')).toMatchObject({
        revision: '2026-07-18',
        namespace: model,
        conformanceType: 'implement',
        features: ['interface-counters']
    });
    expect(inventory.moduleSets[0].importOnlyModules.find(item => item.name === 'netnexus-mock-types')).toMatchObject({
        implemented: false,
        revision: '2026-07-18',
        conformanceType: 'import'
    });
    const downloaded = await post('modules/download', {
        modules: [{ name: 'netnexus-mock-device', revision: '2026-07-18' }],
        includeDependencies: true
    });
    expect(downloaded).toMatchObject({ persisted: 2, downloaded: 2, failed: [], partial: false });
    expect(downloaded.imported.imported.map(item => item.name)).toEqual([
        'netnexus-mock-device',
        'netnexus-mock-types'
    ]);
    const compiled = await app.api('yang/compile', 'POST', { profileId });
    expect(compiled).toMatchObject({
        success: true,
        schemaAvailable: true,
        summary: { compiledFiles: 2, failedFiles: 0 }
    });
    expect(compiled.schemaTree.nodeCount).toBeGreaterThan(0);
});

test('NETCONF correlates parallel filtered replies and keeps the session after malformed RPCs', async ({
    app,
    page
}) => {
    const { post, operation, rejected } = await connected(app, page);
    const read = (messageId, xml) => operation('get', { messageId, filter: { type: 'subtree', xml } });
    const [state, system, selected, missing] = await Promise.all([
        read('state', '<state xmlns=""><session-count/></state>'),
        read('system', '<m:system xmlns:m="' + model + '"><m:hostname/></m:system>'),
        read(
            'selected',
            '<interfaces xmlns="' + model + '"><interface><name>eth0</name><enabled/></interface></interfaces>'
        ),
        read('missing', '<state xmlns="urn:wrong"><session-count/></state>')
    ]);
    expect(state).toMatchObject({ messageId: 'state', errors: [] });
    expect(state.data).toEqual({ state: { 'session-count': '1' } });
    expect(system.messageId).toBe('system');
    expect(system.data).toEqual({ system: { hostname: 'netnexus-mock' } });
    expect(selected.messageId).toBe('selected');
    expect(selected.data).toEqual({ interfaces: { interface: { name: 'eth0', enabled: 'true' } } });
    expect(missing.messageId).toBe('missing');
    expect(missing.data).toBe('');
    const invalid = await rejected('rpc', { rpc: '<rpc xmlns="' + base + '" message-id="bad"><get/><get/></rpc>' });
    expect(invalid.msg).toContain('RPC 只能包含一个操作');
    // A peer rpc-error is a parsed NETCONF reply. Local XML failures reject the API call above.
    const badSource = await operation('get-config', { source: 'missing', messageId: 'bad-source' });
    expect(badSource).toMatchObject({
        ok: false,
        messageId: 'bad-source',
        errors: [{ tag: 'invalid-value', type: 'application', severity: 'error' }]
    });
    const rpc =
        '<rpc xmlns="' + base + '" message-id="healthy"><get-config><source><running/></source></get-config></rpc>';
    const healthy = await post('rpc', { rpc });
    expect(healthy.messageId).toBe('healthy');
    expect(healthy.data.system.hostname).toBe('netnexus-mock');
});

test('NETCONF host pin mismatch and password failure leave the saved profile usable', async ({ app, page }) => {
    const { profileId, post, rejected } = await connected(app, page);
    const original = await post('session');
    expect(await post('disconnect')).toMatchObject({ connected: false, status: 'disconnected' });
    const stale = 'SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA';
    const mismatch = await rejected('connect', { hostKeyFingerprint: stale });
    expect(mismatch.data).toMatchObject({
        code: 'NETCONF_HOST_KEY_MISMATCH',
        details: { profileId, expectedFingerprint: stale, observedFingerprint: original.hostKeyFingerprint }
    });
    expect((await post('session')).connected).toBe(false);
    const invalid = await rejected('connect', { password: 'incorrect' });
    expect(invalid.data.code).not.toBe('NETCONF_HOST_KEY_MISMATCH');
    expect(invalid.msg).toContain('SSH 认证失败');
    const profiles = await app.api('netconf/profiles');
    const saved = profiles.profiles.find(profile => profile.id === profileId);
    expect(saved.hostKeyFingerprint).toBe(original.hostKeyFingerprint);
    expect(saved).not.toHaveProperty('password');
    const reconnected = await post('connect');
    expect(reconnected).toMatchObject({ connected: true, hostKeyFingerprint: original.hostKeyFingerprint });
    expect(reconnected.sessionId).not.toBe(original.sessionId);
    expect((await post('disconnect')).connected).toBe(false);
    expect(await app.api('yang/runtime')).toMatchObject({ processRunning: false, activeProfileId: '' });
});

test('NETCONF periodic YANG Push validates, modifies and terminates a tracked subscription', async ({ app, page }) => {
    const { profileId, post, operation, rejected } = await connected(app, page);
    const subscription = {
        targetType: 'datastore',
        datastore: 'operational',
        updateTrigger: 'periodic',
        period: 20,
        filter: { type: 'subtree', xml: '<state xmlns="' + model + '"><datastore-revision/></state>' }
    };
    const established = await operation('establish-subscription', subscription);
    const { id, publisherSubscriptionId, sessionId } = established.subscription;
    expect(established.subscription).toMatchObject({ profileId, state: 'ACTIVE', datastore: 'operational' });
    expect(publisherSubscriptionId).toMatch(/^[1-9]\d*$/);
    expect(id).not.toBe(publisherSubscriptionId);
    const immutable = await rejected('operations', { operation: 'modify-subscription', id, stream: 'other' });
    expect(immutable.data.code).toBe('NETCONF_SUBSCRIPTION_PARAMETER_IMMUTABLE');
    const modified = await operation('modify-subscription', { id, updateTrigger: 'periodic', period: 30 });
    expect(modified.ok).toBe(true);
    expect(modified.subscription.id).toBe(id);
    expect(String(modified.subscription.period)).toBe('30');
    expect(modified.requestXml).toContain('<id>' + publisherSubscriptionId + '</id>');
    await expect.poll(async () => (await post('notifications/history')).total).toBeGreaterThan(0);
    const notification = (await post('notifications/history')).notifications.find(
        item => item.eventName === 'push-update'
    );
    expect(notification).toMatchObject({ profileId, sessionId, subscriptionId: id, publisherSubscriptionId });
    expect(notification.xml).toContain('datastore-revision');
    expect(notification.xml).not.toContain('<hostname>');
    expect(await post('subscriptions')).toMatchObject({ activeCount: 1, liveCount: 1 });
    const removed = await operation('delete-subscription', { id });
    expect(removed).toMatchObject({ ok: true, subscription: { id, state: 'TERMINATED' } });
    const duplicate = await rejected('operations', { operation: 'delete-subscription', id });
    expect(duplicate.data.code).toBe('NETCONF_SUBSCRIPTION_NOT_TRACKED');
    expect(await post('subscriptions')).toMatchObject({ activeCount: 0, liveCount: 0 });
});

test('NETCONF legacy subscription rejects duplicates, archives on disconnect and allows a fresh session', async ({
    app,
    page
}) => {
    const { post, operation, rejected } = await connected(app, page);
    const subscribe = () => operation('create-subscription', { stream: 'NETCONF' });
    const first = await subscribe();
    expect(first).toMatchObject({ ok: true, subscription: { type: 'rfc5277', state: 'ACTIVE' } });
    const duplicate = await rejected('operations', { operation: 'create-subscription', stream: 'NETCONF' });
    expect(duplicate.data.code).toBe('NETCONF_SUBSCRIPTION_ALREADY_ACTIVE');
    expect((await post('session')).activeSubscriptionCount).toBe(1);
    expect(await post('disconnect')).toMatchObject({ connected: false, activeSubscriptions: [] });
    expect(await post('subscriptions')).toMatchObject({
        activeCount: 0,
        subscriptions: [{ id: first.subscription.id, state: 'TERMINATED' }]
    });
    await post('connect');
    const next = await subscribe();
    expect(next.subscription.id).not.toBe(first.subscription.id);
    expect(next.subscription.sessionId).not.toBe(first.subscription.sessionId);
    expect((await post('subscriptions')).activeCount).toBe(1);
});

test('NETCONF 1.1 preserves a fragmented Unicode reply, then reads and discards the candidate', async ({
    app,
    page
}) => {
    const { post, operation } = await connected(app, page);
    // Ten UTF-8 bytes per unit, with the sentinel outside both preview segments.
    const text = '中文🙂'.repeat(105000);
    const payload = text + 'middle-sentinel' + text;
    const rpc =
        '<edit-config><target><candidate/></target><config><system xmlns="' +
        model +
        '">' +
        '<contact>' +
        payload +
        '</contact></system></config></edit-config>';
    expect((await post('rpc', { rpc })).ok).toBe(true);
    const read = source =>
        operation('get-config', {
            source,
            filter: { type: 'subtree', xml: '<system xmlns="' + model + '"><contact/></system>' }
        });
    const reply = await read('candidate');
    expect(reply.errors).toEqual([]);
    expect(reply.replyBytes).toBeGreaterThan(2 * 1024 * 1024);
    expect(reply.replyTruncated).toBe(true);
    expect(reply.replyFileToken).toBeTruthy();
    expect(reply.reply).not.toContain('middle-sentinel');
    expect(reply.reply).not.toContain('\ufffd');
    const running = await read('running');
    expect(running.data.system.contact).toBe('netnexus@example.test');
    expect((await operation('discard-changes')).ok).toBe(true);
    const restored = await read('candidate');
    expect(restored.data.system.contact).toBe(running.data.system.contact);
    await post('disconnect');
    const saved = await post('replies/download', { token: reply.replyFileToken });
    expect(Buffer.byteLength(saved.content)).toBe(reply.replyBytes);
    expect(saved.content.includes('<contact>' + payload + '</contact>')).toBe(true);
});

test('NETCONF on-change push sends a filtered initial snapshot, patch and resync', async ({ app, page }) => {
    const { post, operation } = await connected(app, page);
    const setup = await operation('establish-subscription', {
        targetType: 'datastore',
        datastore: 'running',
        updateTrigger: 'on-change',
        syncOnStart: true,
        dampeningPeriod: 10,
        filter: { type: 'subtree', xml: '<system xmlns="' + model + '"><hostname/></system>' }
    });
    const { id } = setup.subscription;
    const notifications = async eventName => {
        const history = await post('notifications/history');
        return history.notifications.filter(item => item.subscriptionId === id && item.eventName === eventName);
    };
    await expect.poll(async () => (await notifications('push-update')).length).toBe(1);
    const [initial] = await notifications('push-update');
    expect(initial.xml).toContain('<hostname>netnexus-mock</hostname>');
    expect(initial.xml).not.toContain('netnexus@example.test');
    const rpc =
        '<edit-config><target><running/></target><config><system xmlns="' +
        model +
        '">' +
        '<hostname>yang-push-change</hostname></system></config></edit-config>';
    expect((await post('rpc', { rpc })).ok).toBe(true);
    await expect.poll(async () => (await notifications('push-change-update')).length).toBe(1);
    const [patch] = await notifications('push-change-update');
    expect(patch.xml).toContain('/netnexus-mock-device:system/hostname');
    expect(patch.xml).toContain('yang-push-change');
    expect((await operation('resync-subscription', { id })).ok).toBe(true);
    await expect.poll(async () => (await notifications('push-update')).length).toBe(2);
    const [refreshed] = await notifications('push-update');
    expect(refreshed.xml).toContain('<hostname>yang-push-change</hostname>');
    expect(refreshed.id).not.toBe(initial.id);
    expect((await operation('delete-subscription', { id })).ok).toBe(true);
});
