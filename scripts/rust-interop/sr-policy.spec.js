const { test, expect, host, port } = require('../rust-e2e/server');
const { startGoBgpPeer } = require('../e2e-support/gobgp-sr-policy-peer');
const ipaddr = require('ipaddr.js');

const simulatorAs = 65001;
const goBgpAs = 65002;
const mpls = { segmentType: 'mpls', segments: [16003, 1048575], bindingSid: 16002, preference: 150, weight: 3 };
const srv6 = {
    segmentType: 'srv6',
    segments: ['2001:db8:ab::3', '2001:db8:cd::4'],
    bindingSid: '2001:db8:ef::2',
    preference: 200,
    weight: 7
};
const families = [
    {
        afi: 1,
        addressFamily: 19,
        resource: 'bgp/routes/Ipv4SrPolicy',
        endpoint: '198.51.100.11',
        nextHop: '192.0.2.9',
        initial: mpls,
        replacement: srv6
    },
    {
        afi: 2,
        addressFamily: 18,
        resource: 'bgp/routes/Ipv6SrPolicy',
        endpoint: '2001:db8:10::11',
        nextHop: '2001:db8::9',
        initial: srv6,
        replacement: mpls
    }
];

const groupId = family => 'gobgp-sr-policy-' + family.afi;
const identity = family => ({
    addressFamily: family.addressFamily,
    distinguisher: 17,
    color: 100,
    endpoint: family.endpoint
});

function announce(app, family, path) {
    return app.api(family.resource + '/announce', 'POST', {
        ...identity(family),
        groupId: groupId(family),
        count: 2,
        mpNextHop: family.nextHop,
        ...path
    });
}

async function established(app, family, timeout) {
    await expect
        .poll(
            async () => {
                const peers = await app.api('bgp/peers');
                return peers[family.addressFamily]?.find(p => p.peerIp === host)?.peerState;
            },
            { timeout }
        )
        .toBe('Established');
}

// The RIB alone cannot distinguish an in-place change from withdrawal followed
// by a fresh announcement. GoBGP counts each NLRI before applying policy.
async function expectPeer(peer, family, path, distinguishers, updates, withdrawals) {
    // GoBGP 4.12 exposes the SRv6 binding SID as an opaque sub-TLV, including the two leading flag/reserved octets.
    const binding =
        typeof path.bindingSid === 'number'
            ? { bindingSid: path.bindingSid }
            : {
                  bindingSidRaw: Buffer.from([0, 0, ...ipaddr.IPv6.parse(path.bindingSid).toByteArray()]).toString(
                      'hex'
                  )
              };
    const routes = distinguishers.map(distinguisher => ({
        distinguisher,
        color: 100,
        endpoint: family.endpoint,
        nextHop: family.nextHop,
        preference: path.preference,
        weight: path.weight,
        ...binding,
        segments: path.segments
    }));
    await expect
        .poll(
            async () => {
                const snapshot = await peer.snapshot(family.afi);
                snapshot.routes.sort((a, b) => a.distinguisher - b.distinguisher);
                return snapshot;
            },
            { timeout: 10000, intervals: [100], message: 'GoBGP AFI ' + family.afi + ' / SAFI 73 RIB and counters' }
        )
        .toStrictEqual({ routes, updates, withdrawals });
}

test('GoBGP receives IPv4 and IPv6 SR Policy replacements and exact single and group withdrawals', async ({ app }) => {
    // The shared launcher may build GoBGP from an empty Go build cache.
    test.setTimeout(12 * 60 * 1000);
    const bgpPort = await port();
    const addressFamily = families.map(family => family.addressFamily);
    const saved = await app.config('bgp', {
        localAs: simulatorAs,
        routerId: '192.0.2.1',
        port: String(bgpPort),
        addressFamily
    });
    const state = await app.api('bgp/runtime', 'PUT', { running: true, revision: saved.revision });
    expect(state.running).toBe(true);
    await app.api('bgp/peers/ipv4', 'POST', {
        peerIp: host,
        peerAs: goBgpAs,
        holdTime: 90,
        openCap: [1, 2, 65],
        addressFamily
    });
    const peer = await startGoBgpPeer({
        port: bgpPort,
        localAs: goBgpAs,
        peerAs: simulatorAs,
        routerId: '192.0.2.2'
    });
    try {
        for (const family of families) {
            await established(app, family, 30000);
            await expectPeer(peer, family, family.initial, [], 0, 0);
        }
        for (const family of families) {
            expect((await announce(app, family, family.initial)).added).toBe(2);
            await expectPeer(peer, family, family.initial, [17, 18], 2, 0);
        }
        for (const family of families) {
            expect((await announce(app, family, family.replacement)).updated).toBe(2);
            await expectPeer(peer, family, family.replacement, [17, 18], 4, 0);
        }
        for (const family of families) {
            const single = await app.api(family.resource + '/withdraw', 'POST', identity(family));
            expect(single.deleted).toBe(1);
            await expectPeer(peer, family, family.replacement, [18], 4, 1);
            const last = await app.api('bgp/groups/withdraw', 'POST', { groupId: groupId(family) });
            expect(last.deleted).toBe(1);
            await expectPeer(peer, family, family.replacement, [], 4, 2);
            await established(app, family, 1000);
        }
    } finally {
        await peer.close();
    }
});
