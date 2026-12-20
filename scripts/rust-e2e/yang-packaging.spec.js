const { test, expect } = require('./server');
const { withServer } = require('./isolated-server');
const { openDevice } = require('./netconf');
const { getReleaseManifest } = require('../libyang-runtime-config');

test('standalone server compiles and restores models without external YANG tools', async ({ app, request }) => {
    await withServer(
        request,
        async ({ api }) => {
            const { profileId } = await openDevice({ peer: app.peer, api });
            const p = { profileId };
            const compiler = await api('yang/compiler');
            expect(compiler.available).toBe(true);
            expect(compiler.version).toContain(getReleaseManifest().libyangVersion);
            const inventory = await api('netconf/modules/discover', 'POST', p);
            const device = inventory.modules.find(m => m.name === 'netnexus-mock-device');
            expect(device).toBeTruthy();
            const downloaded = await api('netconf/modules/download', 'POST', {
                ...p,
                modules: [device],
                includeDependencies: true
            });
            expect(downloaded.failed).toEqual([]);
            const result = await api('yang/compile', 'POST', p);
            expect(result).toMatchObject({ success: true, schemaAvailable: true });
            const workspace = () => api('yang/workspace', 'POST', p);
            const before = await workspace();
            expect(before.compileId).toBeTruthy();
            expect(before.schemaTree).toBeTruthy();
            await api('netconf/disconnect', 'POST', p);
            expect((await api('yang/runtime')).running).toBe(false);
            await api('netconf/connect', 'POST', p);
            expect(await workspace()).toMatchObject({ compileId: before.compileId, schemaTree: before.schemaTree });
            await api('netconf/disconnect', 'POST', p);
        },
        { standalone: true }
    );
});
