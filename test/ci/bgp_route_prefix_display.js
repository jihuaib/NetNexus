const assert = require('node:assert/strict');
const BgpRoute = require('../../electron/worker/bgp/bgpRoute');
const BgpPeer = require('../../electron/worker/bgp/bgpPeer');
const BmpSession = require('../../electron/worker/bmp/bmpSession');
const BmpBgpRoute = require('../../electron/worker/bmp/bmpBgpRoute');
const { loadBmpWorkerClass } = require('./helpers/bmpWorkerLoader');
const { BGP_MVPN_ROUTE_TYPE } = require('../../electron/const/bgpConst');
const { parseNlriEntry } = require('../../electron/utils/bgp/addressFamily');
const { encodeMdtNlri } = require('../../electron/utils/bgp/addressFamily/mdt');
const { encodeSrPolicyNlri } = require('../../electron/utils/bgp/addressFamily/srPolicy');
const { encodeVpnNlri, encodeEvpnNlri, normalizeEvpnRoute } = require('../../electron/utils/bgp/simulator/bgpVpnEvpn');
const { formatBgpRoutePrefix } = require('../../electron/utils/bgp/bgpUtils');

const BmpWorker = loadBmpWorkerClass(__dirname, module);
const configured = { attributePolicy: 'configured' };
const peer = Object.assign(Object.create(BgpPeer.prototype), { getRouteAttr: () => configured, session: {} });

function checkPrefix(afi, safi, fields, encode, expected) {
    const saved = Object.assign(new BgpRoute({ afi, safi }), fields);
    const wire = Buffer.from(encode(saved));
    const { position, route: nlri } = parseNlriEntry(wire, 0, afi, safi);
    assert.equal(position, wire.length);
    assert.notEqual(nlri.valid, false, nlri.errors?.join(', '));
    const observed = new BmpBgpRoute();
    BmpSession.prototype.setRouteNlri(observed, nlri, afi, safi);
    const detail = observed.getRouteInfo();
    const bmpPrefix = formatBgpRoutePrefix(detail);
    assert.equal(bmpPrefix, expected);
    assert.equal(formatBgpRoutePrefix(saved.getRouteInfo(configured)), bmpPrefix);
    for (const summary of [observed.getRouteListInfo(), BmpWorker.prototype.toRouteListInfo(detail)]) {
        assert.equal(summary.displayPrefix, bmpPrefix);
        assert.equal(formatBgpRoutePrefix(summary), bmpPrefix);
    }
}

checkPrefix(1, 2, { ip: '192.0.2.15', mask: 24 }, route => peer.buildIpPrefixNlri(route), '192.0.2.0/24');
checkPrefix(2, 2, { ip: '2001:db8::1', mask: 64 }, route => peer.buildIpPrefixNlri(route), '2001:db8::/64');
checkPrefix(
    1,
    66,
    { rd: '192.0.2.1:42', originatingRouterIp: '192.0.2.2', groupIp: '232.1.1.1' },
    encodeMdtNlri,
    '192.0.2.1:42 · 192.0.2.2 · 232.1.1.1'
);
checkPrefix(1, 1, { ip: '192.0.2.15', mask: 24 }, route => peer.buildIpPrefixNlri(route), '192.0.2.0/24');
checkPrefix(2, 1, { ip: '2001:db8::1', mask: 0 }, route => peer.buildIpPrefixNlri(route), '::/0');
checkPrefix(
    1,
    4,
    { ip: '192.0.2.0', mask: 24, label: 16 },
    route => peer.buildLabeledUnicastNlri(route),
    '192.0.2.0/24'
);
checkPrefix(1, 128, { ip: '0.0.0.0', mask: 0, rd: '0:0' }, route => encodeVpnNlri(route, 1), '0.0.0.0/0');
checkPrefix(
    2,
    128,
    { ip: '2001:db8::abcd', mask: 64, rd: '65000:17' },
    route => encodeVpnNlri(route, 2),
    '2001:db8::/64'
);
for (const [dqpn, suffix] of [
    [null, ''],
    [0, ' · DQPN 0/8'],
    [300, ' · DQPN 300/16'],
    [65536, ' · DQPN 65536/24']
]) {
    checkPrefix(
        2,
        241,
        { ip: '2001:db8::1', mask: 128, dqpn },
        route => peer.buildQpNlri(route),
        `2001:db8::1/128${suffix}`
    );
}
const esi = '00:11:22:33:44:55:66:77:88:99';
const rd = '192.0.2.1:5';
const evpnCases = [
    [{ routeType: 1, esi }, `evpn:ad:esi=${esi}:tag=100`],
    [
        { routeType: 2, macAddress: 'aa:bb:cc:dd:ee:ff', ipAddress: '2001:0:0:1::2' },
        `evpn:mac-ip:tag=100:mac=aa:bb:cc:dd:ee:ff:ip=2001:0:0:1::2`
    ],
    [{ routeType: 3, originatingRouterIp: '192.0.2.1' }, `evpn:imet:tag=100:origin=192.0.2.1`],
    [{ routeType: 4, esi, originatingRouterIp: '192.0.2.1' }, `evpn:es:esi=${esi}:origin=192.0.2.1`],
    [
        { routeType: 5, ip: '2001:db8:1::9', mask: 64, gatewayIp: '2001:db8::1' },
        `evpn:ip-prefix:tag=100:2001:db8:1::/64`
    ]
];
for (const [fields, expected] of evpnCases) {
    for (const encapsulationType of ['mpls', 'vxlan']) {
        const route = normalizeEvpnRoute({ ...fields, rd, ethernetTagId: 100, encapsulationType });
        checkPrefix(25, 70, route, encodeEvpnNlri, expected);
    }
    assert.equal(
        formatBgpRoutePrefix({ afi: 25, safi: 70, routeType: fields.routeType, ip: expected, mask: 240 }),
        expected
    );
}
const type5Key = evpnCases[4][1];
for (const gw of ['::', '2001:db8::1', '2001:db8::7']) {
    const legacy = `${type5Key.replace('tag=', rd + ':tag=')}:gw=${gw}`;
    assert.equal(formatBgpRoutePrefix({ afi: 25, safi: 70, displayPrefix: legacy }), type5Key);
    assert.equal(formatBgpRoutePrefix({ afi: 25, safi: 70, ip: legacy }), type5Key);
    assert.equal(formatBgpRoutePrefix({ match: { routeIdentity: legacy } }), type5Key);
    assert.equal(
        formatBgpRoutePrefix({
            afi: 25,
            safi: 70,
            routeType: 5,
            rd,
            ethernetTagId: 100,
            ip: '2001:db8:1::abcd',
            mask: 64,
            gatewayIp: gw,
            label: 8765,
            pathId: 55,
            esi
        }),
        type5Key
    );
}
const mvpnFields = {
    rd: '65000:1',
    sourceAs: 65000,
    sourceIp: '192.0.2.5',
    groupIp: '239.1.1.1',
    originatingRouterIp: '192.0.2.8',
    leafRouteKey: '020c00000064000000010000ffff'
};
for (const [typeName, routeType] of Object.entries(BGP_MVPN_ROUTE_TYPE)) {
    const fields = { ...mvpnFields, routeType };
    const raw = peer.buildMvpnNlri(fields).subarray(2).toString('hex');
    const suffixes = {
        1: 'Origin 192.0.2.8',
        2: 'AS 65000',
        3: 'Source 192.0.2.5 · Group 239.1.1.1 · Origin 192.0.2.8',
        4: 'Key [MVPN INTER_AS_I_PMSI_AD · AS 65535] · Origin 192.0.2.8',
        5: 'Source 192.0.2.5 · Group 239.1.1.1',
        6: 'AS 65000 · Source 192.0.2.5 · Group 239.1.1.1',
        7: 'AS 65000 · Source 192.0.2.5 · Group 239.1.1.1'
    };
    const expected = `MVPN ${typeName} · ${suffixes[routeType]}`;
    checkPrefix(1, 5, fields, route => peer.buildMvpnNlri(route), expected);
    assert.equal(formatBgpRoutePrefix({ afi: 1, safi: 5, routeType, rawNlri: `0x${raw}` }), expected);
    assert.equal(formatBgpRoutePrefix({ afi: 1, safi: 5, routeType, ip: expected }), expected);
}
checkPrefix(
    1,
    73,
    { distinguisher: 0, color: 5, endpoint: '192.0.2.1' },
    route => encodeSrPolicyNlri(route, 1),
    'sr-policy:0:5:192.0.2.1'
);
checkPrefix(
    2,
    73,
    { distinguisher: 0, color: 5, endpoint: '2001:db8:0:0::1' },
    encodeSrPolicyNlri,
    'sr-policy:0:5:2001:db8::1'
);
assert.equal(
    formatBgpRoutePrefix({ afi: 1, safi: 5, routeType: 3, rd: '65000:3', sourceIp: '192.0.2.15' }),
    'MVPN S_PMSI_AD · Source 192.0.2.15'
);
assert.equal(
    formatBgpRoutePrefix({ afi: 1, safi: 5, routeType: 2, ...mvpnFields }),
    'MVPN INTER_AS_I_PMSI_AD · AS 65000'
);
assert.equal(formatBgpRoutePrefix({ afi: 1, safi: 128, ip: '10.1.2.3/24', mask: 31, rd: '0:0' }), '10.1.2.0/24');
assert.equal(
    formatBgpRoutePrefix({ route: { ip: '10.0.0.8', mask: 8 }, match: { displayPrefix: 'stored prefix' } }),
    'stored prefix'
);
assert.equal(formatBgpRoutePrefix({ afi: 25, safi: 70, nlriDetail: { formatted: 'saved EVPN' } }), 'saved EVPN');
assert.equal(formatBgpRoutePrefix({ afi: 25, safi: 70, routeIdentity: 'saved EVPN' }), 'saved EVPN');
assert.equal(formatBgpRoutePrefix({ match: { routeIdentity: '0|0:0|internal' } }), '-');
assert.equal(
    formatBgpRoutePrefix({ afi: 1, safi: 241, route: { ip: '198.51.100.3', mask: 32, dqpn: 3 } }),
    '198.51.100.3/32 · DQPN 3'
);
assert.equal(
    formatBgpRoutePrefix({
        afi: 1,
        safi: 241,
        nlriDetail: { prefix: '198.51.100.3', length: 32, dqpn: 3, dqpnBits: 4 }
    }),
    '198.51.100.3/32 · DQPN 3/4'
);
for (const mask of [null, '', 999, -1]) assert.equal(formatBgpRoutePrefix({ ip: '2001:db8::1', mask }), '2001:db8::1');
console.log('BGP and BMP route prefix display passed');
