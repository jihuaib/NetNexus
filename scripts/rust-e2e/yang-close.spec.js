// The compiler is linked into the worker. An isolated FIFO gives us proof the
// worker reached a read before we disconnect, without relying on model size.
const { execFileSync } = require('node:child_process');
const { constants, closeSync, openSync } = require('node:fs');
const fs = require('node:fs/promises');
const path = require('node:path');
const { performance } = require('node:perf_hooks');
const { test, expect } = require('./server');
const { openDevice } = require('./netconf');

async function findFile(dir, pattern) {
    for (const entry of await fs.readdir(dir, { withFileTypes: true })) {
        const candidate = path.join(dir, entry.name);
        if (entry.isDirectory()) {
            const nested = await findFile(candidate, pattern);
            if (nested) return nested;
        } else if (entry.isFile() && pattern.test(entry.name)) return candidate;
    }
}

for (const [action, operation] of [
    ['disconnect', 'compile'],
    ['disconnect', 'workspace'],
    ['delete', 'workspace']
]) {
    test(action + ' aborts a blocked YANG ' + operation + ' before returning', async ({ app, page }) => {
        const { profileId } = await openDevice(app);
        const profile = { profileId };
        const deleting = action === 'delete';
        const { revision } = (await app.api('netconf/profiles')).profiles.find(p => p.id === profileId);
        const files = [
            {
                filePath: 'ietf-interfaces.yang',
                source: 'module ietf-interfaces { yang-version 1.1; namespace "urn:ietf:params:xml:ns:yang:ietf-interfaces"; prefix if; revision 2018-02-20; container root { leaf a { type string; } } }'
            }
        ];
        const imported = await app.api('yang/modules/import', 'POST', { profileId, files });
        expect(imported.summary.imported).toBe(1);
        const restore = operation === 'workspace';
        if (restore) {
            expect((await app.api('yang/compile', 'POST', profile)).success).toBe(true);
            await app.api('netconf/disconnect', 'POST', profile);
            await app.api('netconf/connect', 'POST', profile);
        }
        const workers = async () => (await app.api('processes')).processes.filter(p => p.displayName === 'YANG');
        const initial = await workers();
        expect(initial).toHaveLength(1);
        const file = await findFile(app.dir, restore ? /^schema-.+\.json$/ : /^[a-f0-9]{64}\.yang$/);
        expect(file).toBeTruthy();
        const original = file + '.original';
        const token = await page.evaluate(() => sessionStorage.getItem('netnexus.session'));
        await fs.rename(file, original);
        execFileSync('mkfifo', [file]);
        let writer;
        try {
            const pending = page.request.post(app.origin + '/api/v2/yang/' + operation, {
                headers: { Origin: app.origin, Authorization: 'Bearer ' + token },
                data: { profileId, force: true }
            });
            await expect
                .poll(() => {
                    try {
                        writer = openSync(file, constants.O_WRONLY | constants.O_NONBLOCK);
                        return true;
                    } catch (e) {
                        if (e.code !== 'ENXIO') throw e;
                        return false;
                    }
                })
                .toBe(true);
            const start = performance.now();
            if (deleting) {
                expect(await app.api('netconf/profiles/delete', 'POST', { profileId, revision })).toBe(true);
            } else {
                await app.api('netconf/disconnect', 'POST', profile);
            }
            const elapsed = performance.now() - start;
            expect((await (await pending).json()).status).toBe('error');
            expect(elapsed).toBeLessThan(5000);
            expect(await workers()).toEqual([]);
            expect(() => process.kill(initial[0].pid, 0)).toThrow(/ESRCH/);
        } finally {
            if (writer !== undefined) closeSync(writer);
            if (!deleting) await fs.rename(original, file);
        }
        if (deleting) {
            expect((await app.api('netconf/profiles')).profiles).toEqual([]);
            expect(await findFile(app.dir, /^workspace\.json$/)).toBeUndefined();
            expect((await app.api('yang/workspace', 'POST', profile)).schemaAvailable).toBe(false);
            return;
        }
        await app.api('netconf/connect', 'POST', profile);
        expect((await app.api('yang/compile', 'POST', profile)).success).toBe(true);
        await app.api('netconf/disconnect', 'POST', profile);
    });
}
