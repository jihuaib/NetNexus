const { once } = require('node:events');
const { createInterface } = require('node:readline');
const { expect, host } = require('./server');

async function openDevice(app) {
    const credentials = { username: 'netconf', password: 'netconf' };
    const peer = app.peer(
        'netconf',
        '--host',
        host,
        '--port',
        0,
        '--username',
        credentials.username,
        '--password',
        credentials.password
    );
    const lines = createInterface({ input: peer.stdout });
    const [ready] = await once(lines, 'line', { signal: AbortSignal.timeout(10000) }).finally(() => lines.close());
    expect(ready).toMatch(/^\[NETCONF Mock\] ready /);
    const fingerprint = ready.match(/fingerprint="([^"]+)"/)[1];
    const profile = await app.api('netconf/profiles/save', 'POST', {
        name: 'Local NETCONF device',
        host,
        port: Number(ready.match(/port=(\d+)/)[1]),
        ...credentials,
        hostKeyPolicy: 'strict',
        hostKeyFingerprint: fingerprint
    });
    const profileId = profile.id;
    const session = await app.api('netconf/connect', 'POST', { profileId });
    expect(session.hostKeyFingerprint).toBe(fingerprint);
    expect(session.baseVersion).toBe('1.1');

    return { profileId, peer };
}

async function connectDevice(app) {
    const { profileId } = await openDevice(app);
    return profileId;
}

module.exports = { connectDevice, openDevice };
