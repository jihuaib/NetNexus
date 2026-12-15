const assert = require('node:assert/strict');

process.env.NODE_ENV = 'test';
const BgpConst = require('../../electron/const/bgpConst');
const BgpSession = require('../../electron/worker/bgp/bgpSession');
const BgpPeer = require('../../electron/worker/bgp/bgpPeer');
const { freezeCanonicalAttr } = require('../../electron/worker/bgp/bgpPathAttrStore');
const { parseBgpPacket } = require('../../electron/utils/bgp/bgpPacketParser');
const { formatAsPath } = require('../../electron/utils/bgp/bgpAsPath');

const {
    PEER_TYPE_CONFED_IBGP: internal,
    PEER_TYPE_CONFED_EBGP: member,
    PEER_TYPE_EBGP: external
} = BgpConst.BGP_PEER_TYPE;
const { AS_PATH, AS4_PATH, LOCAL_PREF, MED } = BgpConst.BGP_PATH_ATTR;
const as4 = BgpConst.BGP_CAP_FLAGS.FOUR_OCTET_AS;

function configured(...pathAttributes) {
    return freezeCanonicalAttr({
        attributePolicy: 'configured',
        configuredAttributes: pathAttributes.map(entry => entry.type),
        pathAttributes
    });
}

function fixture(afi) {
    const ipv6 = afi === 2;
    const session = new BgpSession(0, ipv6 ? '2001:db8::1' : '192.0.2.1', new Map());
    session.localAs = 65001;
    session.localIp = ipv6 ? '2001:db8::2' : '192.0.2.2';
    session.localCapFlags = as4;
    const peer = new BgpPeer(session, { afi, safi: 1, getRouteAttr: route => route.attr });
    function send(peerType, attr, { id = 65000, legacy = false } = {}) {
        session.peerType = peerType;
        session.confederationId = id;
        session.advertisedAs = id && peerType === external ? id : session.localAs;
        session.peerCapFlags = legacy ? 0 : as4;
        const route = ipv6
            ? { ip: '2001:db8:1::', mask: 64, mpNextHop: '2001:db8::3', attr }
            : { ip: '203.0.113.0', mask: 24, attr };
        const result = ipv6 ? peer.buildUpdateMpMsg([route], 0) : peer.buildUpdateMsgIpv4([route], 0);
        assert.equal(result.index, 1);
        const packet = parseBgpPacket(result.buffer, { asnSize: legacy ? 2 : 4 });
        assert.ok(packet.valid, packet.error);
        const attrs = code => packet.pathAttributes.filter(item => item.typeCode === code);
        return {
            paths: attrs(AS_PATH).map(attr => formatAsPath(attr.segments)),
            as4Paths: attrs(AS4_PATH).map(attr => formatAsPath(attr.segments)),
            prefs: attrs(LOCAL_PREF).map(attr => attr.localPref),
            meds: attrs(MED).map(attr => attr.med)
        };
    }
    return { send, peer };
}

for (const afi of [1, 2]) {
    const { send, peer } = fixture(afi);
    for (const [peerType, expected] of [
        [internal, ''],
        [member, '(65001)'],
        [external, '65000']
    ]) {
        const result = send(peerType, {});
        assert.deepEqual(result.paths, [expected]);
        assert.deepEqual(result.prefs, peerType === external ? [] : [100]);
        assert.equal(peer.getPeerInfo().advertisedAs, peerType === external ? 65000 : 65001);
        assert.equal(peer.getPeerInfo().confederationId, 65000);
        assert.equal(peer.getPeerInfo().localAs, 65001);
    }
    const route = configured(
        { type: 'asPath', value: '100 200' },
        { type: 'localPref', value: 333 },
        { type: 'med', value: 42 }
    );
    const snapshot = JSON.stringify(route);
    for (const [peerType, path] of [
        [internal, '100 200'],
        [member, '(65001) 100 200'],
        [external, '65000 100 200']
    ]) {
        const result = send(peerType, route);
        assert.deepEqual(result.paths, [path]);
        assert.deepEqual(result.prefs, peerType === external ? [] : [333]);
        assert.deepEqual(result.meds, [42]);
    }
    assert.deepEqual(send(external, route, { id: 64512 }).paths, ['64512 100 200']);
    assert.deepEqual(send(external, route, { id: 0 }).paths, ['65001 100 200']);
    assert.deepEqual(send(external, route, { id: 0 }).prefs, [333]);
    assert.equal(JSON.stringify(route), snapshot, 'no peer-specific values persisted on the shared route');

    const manual = configured(
        { type: 'asPath', segmentType: 3, value: '65003' },
        { type: 'asPath', segmentType: 4, value: '65004', prependLocalAs: false },
        { type: 'asPath', value: '100', prependLocalAs: false }
    );
    assert.deepEqual(send(internal, manual).paths, ['(65003)', '[65004]', '100']);
    assert.deepEqual(send(member, manual).paths, ['(65001 65003)', '[65004]', '100']);
    assert.deepEqual(send(external, manual).paths, ['65000', '', '100']);
    assert.deepEqual(send(member, manual).prefs, [], 'a removed Local Pref node stays absent');

    // Mixed MRT path in a single extended-length AS_PATH: (65003) [65004] 100 70000.
    const mixed = '5002001603010000fdeb04010000fdec02020000006400011170';
    const raw = configured({ type: 'custom', value: mixed + '4005040000006380040400000009' });
    assert.deepEqual(send(internal, raw).paths, ['(65003) [65004] 100 70000']);
    assert.deepEqual(send(member, raw).paths, ['(65001 65003) [65004] 100 70000']);
    assert.deepEqual(send(member, raw).prefs, [99]);
    assert.deepEqual(send(external, raw), { paths: ['65000 100 70000'], as4Paths: [], prefs: [], meds: [9] });
    assert.deepEqual(send(external, raw, { id: 80000, legacy: true }), {
        paths: ['23456 100 23456'],
        as4Paths: ['80000 100 70000'],
        prefs: [],
        meds: [9]
    });
    assert.deepEqual(send(member, raw, { legacy: true }).as4Paths, ['100 70000']);
    assert.deepEqual(send(external, raw, { id: 0 }).paths, ['(65003) [65004] 100 70000']);

    const legacyPath = configured(
        { type: 'asPath', value: '100 23456' },
        { type: 'custom', value: 'c0110c03010000fdeb020100011170' }
    );
    assert.deepEqual(send(external, legacyPath).paths, ['65000 100 70000']);
    assert.deepEqual(send(external, legacyPath, { legacy: true }).as4Paths, ['65000 100 70000']);
    assert.throws(
        () => peer.buildRoutePathAttributes({ attr: configured({ type: 'custom', value: '4002020301' }) }),
        /AS 路径/
    );
    assert.throws(() => peer.buildRoutePathAttributes({ attr: { customAttr: '40020603' } }), /自定义路径属性/);

    peer.session.localAs = 4200000001;
    assert.deepEqual(send(member, route).paths, ['(4200000001) 100 200']);
    assert.deepEqual(send(external, route, { id: 4200000000 }).paths, ['4200000000 100 200']);
}

const longPath = Array(255).fill('64512').join(' ');
assert.deepEqual(fixture(1).send(member, configured({ type: 'asPath', segmentType: 3, value: longPath })).paths, [
    `(65001) (${longPath})`
]);
console.log('BGP confederation IPv4 and IPv6 UPDATE tests passed');
