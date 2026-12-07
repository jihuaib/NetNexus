const assert = require('node:assert/strict');
const { setTimeout: delay } = require('node:timers/promises');
const { isDeepStrictEqual } = require('node:util');
const ipaddr = require('ipaddr.js');
const { BgpE2eController } = require('../../../scripts/e2e-support/bgp');
const { startGoBgpPeer } = require('../../../scripts/e2e-support/gobgp-sr-policy-peer');
const { BGP_ADDR_FAMILY } = require('../../../electron/const/bgpConst');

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
        addressFamily: BGP_ADDR_FAMILY.IPV4_SR_POLICY,
        generate: 'generateIpv4SrPolicyRoutes',
        endpoint: '198.51.100.11',
        nextHop: '192.0.2.9',
        initial: mpls,
        replacement: srv6
    },
    {
        afi: 2,
        addressFamily: BGP_ADDR_FAMILY.IPV6_SR_POLICY,
        generate: 'generateIpv6SrPolicyRoutes',
        endpoint: '2001:db8:10::11',
        nextHop: '2001:db8::9',
        initial: srv6,
        replacement: mpls
    }
];

async function callWorker(controller, method, config) {
    const result = await controller.call(method, config);
    assert.equal(result.status, 'success', `${method}: ${result.msg}`);
    return result.data;
}

function groupId(family) {
    return `gobgp-sr-policy-${family.afi}`;
}

async function generate(controller, family, path) {
    return callWorker(controller, family.generate, {
        addressFamily: family.addressFamily,
        groupId: groupId(family),
        distinguisher: 17,
        color: 100,
        endpoint: family.endpoint,
        count: 2,
        mpNextHop: family.nextHop,
        ...path
    });
}

// Compare the peer's accepted RIB and its pre-policy stream. An intervening
// withdrawal and immediate reannouncement would otherwise leave the same RIB.
async function expectPeer(peer, family, path, distinguishers, updates, withdrawals) {
    // GoBGP v4.12.0 preserves the SRv6 Binding SID sub-TLV (20) as opaque.
    // Compare both zero flag/reserved bytes and the complete 16-byte SID.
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
    const expected = { routes, updates, withdrawals };
    const deadline = Date.now() + 10000;
    for (;;) {
        const snapshot = await peer.snapshot(family.afi);
        snapshot.routes.sort((a, b) => a.distinguisher - b.distinguisher);
        if (isDeepStrictEqual(snapshot, expected)) return;
        if (Date.now() >= deadline || snapshot.withdrawals > withdrawals || snapshot.updates > updates) {
            console.error(`Unexpected GoBGP RIB or UPDATE counters for AFI ${family.afi}/SAFI 73`);
            assert.deepEqual(snapshot, expected);
        }
        await delay(100);
    }
}

async function run() {
    const controller = new BgpE2eController();
    let peer;
    try {
        const addressFamily = families.map(family => family.addressFamily);
        await callWorker(controller, 'startBgp', { localAs: simulatorAs, routerId: '192.0.2.1', addressFamily });
        await callWorker(controller, 'configIpv4Peer', {
            peerIp: '127.0.0.1',
            peerAs: goBgpAs,
            holdTime: 90,
            openCap: [1, 2, 65],
            addressFamily
        });
        peer = await startGoBgpPeer({
            port: controller.bgpPort,
            localAs: goBgpAs,
            peerAs: simulatorAs,
            routerId: '192.0.2.2'
        });
        for (const family of families) {
            await controller.waitForPeerState('127.0.0.1', 'Established', 30000, family.addressFamily);
            await expectPeer(peer, family, family.initial, [], 0, 0);
        }
        console.log('Negotiated IPv4 and IPv6 SR Policy with GoBGP v4.12.0 over loopback TCP.');

        for (const family of families) {
            const data = await generate(controller, family, family.initial);
            assert.equal(data.added, 2);
            await expectPeer(peer, family, family.initial, [17, 18], 2, 0);
        }
        for (const family of families) {
            const data = await generate(controller, family, family.replacement);
            assert.equal(data.updated, 2);
            await expectPeer(peer, family, family.replacement, [17, 18], 4, 0);
            console.log(
                `AFI ${family.afi}/73: verified MPLS and SRv6 segment order, MPLS Binding SID and SRv6 Binding SID bytes. Both NLRIs updated without withdrawal.`
            );
        }
        for (const family of families) {
            const { deleted } = await callWorker(
                controller,
                family.afi === 1 ? 'deleteIpv4SrPolicyRoutes' : 'deleteIpv6SrPolicyRoutes',
                { addressFamily: family.addressFamily, distinguisher: 17, color: 100, endpoint: family.endpoint }
            );
            assert.equal(deleted, 1);
            await expectPeer(peer, family, family.replacement, [18], 4, 1);
            await callWorker(controller, 'withdrawRouteGroup', { groupId: groupId(family) });
            await expectPeer(peer, family, family.replacement, [], 4, 2);
            await controller.waitForPeerState('127.0.0.1', 'Established', 1000, family.addressFamily);
            console.log(
                `AFI ${family.afi}/73: GoBGP observed single-route and group withdrawals. The RIB is empty and the session is established.`
            );
        }
    } finally {
        try {
            if (peer) await peer.close();
        } finally {
            await controller.cleanup();
        }
    }
}

run().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
