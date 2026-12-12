const assert = require('node:assert/strict');
const { validateBgpLsConfig } = require('../../shared/bgpLs');
const { encodeBgpLsNlri, makeBgpLsRouteKey, normalizeBgpLsRoute } = require('../../electron/utils/bgp/simulator/bgpLs');
const { parseBgpLsNlri } = require('../../electron/utils/bgp/addressFamily/bgpLs');
const { parseBgpLsAttribute, encodeBgpLsAttribute } = require('../../electron/utils/bgp/bgpLsAttribute');
const { parsePolicyDescriptor } = require('../../electron/utils/bgp/bgpLsPolicy');

const cp = {
    routeType: 5,
    protocolId: 9,
    asn: 65000,
    routerId: '1.1.1.1',
    headend: '192.0.2.1',
    endpoint: '192.0.2.2',
    color: 100,
    protocolOrigin: 2,
    originatorAs: 65000,
    originatorAddress: '192.0.2.1',
    discriminator: 1,
    preference: 100,
    policyName: 'red',
    candidateName: 'primary',
    segments: '2001:db8:1::1,2001:db8:2::1',
    bindingSid: '2001:db8:f::1'
};

// Hand-assembled RFC 9857 headend and candidate descriptor with IPv4 E/O flags.
const fixture = Buffer.from(
    [
        '00050041',
        '09',
        '0000000000000000',
        '01000018',
        '020000040000fde8',
        '0204000401010101',
        '04040004c0000201',
        '022a0018',
        '02000000',
        'c0000202',
        '00000064',
        '0000fde8',
        'c0000201',
        '00000001'
    ].join(''),
    'hex'
);
assert.deepEqual(encodeBgpLsNlri(cp), fixture);
const base = normalizeBgpLsRoute(cp);
const local = validateBgpLsConfig({
    ...cp,
    protocolOrigin: 3,
    originatorAs: undefined,
    originatorAddress: undefined
}).at(0);
assert.equal(local.originatorAs, 0);
assert.equal(local.originatorAddress, '0.0.0.0');
assert.equal(normalizeBgpLsRoute({ ...local, originatorAddress: '::' }).valid, true);
assert.equal(base.valid, true);
assert.equal(base.protocol, 'Segment Routing');
assert.match(base.prefix, /192\.0\.2\.2.*Color 100.*Discriminator 1/);
const attrs = parseBgpLsAttribute(encodeBgpLsAttribute(base.bgpLs));
assert.deepEqual(attrs.errors, []);
const byType = type => attrs.tlvs.find(t => t.type === type);
assert.equal(byType(1202).preference, 100);
assert.equal(byType(1203).display, 'primary');
assert.equal(byType(1213).display, 'red');
assert.equal(byType(1212).bindingSid, cp.bindingSid);
assert.equal(byType(1212).specifiedSid, cp.bindingSid);
assert.deepEqual(byType(1205).segments, cp.segments.split(','));
const mpls = normalizeBgpLsRoute({ ...cp, segments: '16002,16001', bindingSid: '' });
assert.deepEqual(
    parseBgpLsAttribute(encodeBgpLsAttribute(mpls.bgpLs)).tlvs.find(t => t.type === 1205).segments,
    [16002, 16001]
);
assert.deepEqual(
    normalizeBgpLsRoute({ ...cp, policyName: '', candidateName: '', segments: '', bindingSid: '' }).bgpLs,
    [{ type: 1202, value: '8000000000000064' }]
);

for (const vpn of [true, false]) {
    for (const endpoint of ['192.0.2.20', '2001:db8:2::1']) {
        for (const originatorAddress of ['192.0.2.1', '2001:db8:1::1']) {
            const input = { ...cp, vpn, rd: '65000:42', headend: '2001:db8::5', endpoint, originatorAddress };
            const encoded = encodeBgpLsNlri(input);
            const { route } = parseBgpLsNlri(encoded, 0, vpn);
            assert.equal(route.valid, true, route.errors.join(', '));
            if (vpn) assert.equal(route.rd, '65000:42');
            const start = 4 + (vpn ? 8 : 0) + 9 + 4 + 36;
            assert.equal(encoded.readUInt16BE(start), 554);
            const descriptor = parsePolicyDescriptor(encoded.subarray(start + 4));
            assert.equal(descriptor.endpoint, endpoint);
            assert.equal(descriptor.originatorAddress, originatorAddress);
            assert.equal(descriptor.protocolOrigin, 2);
            assert.equal(descriptor.originatorAs, 65000);
            assert.deepEqual(encodeBgpLsNlri(route), encoded);
        }
    }
}
const range = validateBgpLsConfig({ ...cp, count: 2 });
assert.equal(range.at(1).discriminator, 2);
assert.equal(range.range.signature, validateBgpLsConfig({ ...cp, preference: 222, segments: '' }).range.signature);
assert.notEqual(makeBgpLsRouteKey(cp), makeBgpLsRouteKey(range.at(1)));
assert.equal(makeBgpLsRouteKey(cp), makeBgpLsRouteKey({ ...cp, segments: '', preference: 123 }));
for (const patch of [
    { protocolId: 6 },
    { protocolOrigin: 0 },
    { pathId: 1 },
    { vpn: true },
    { count: 2, discriminator: 0xffffffff },
    { originatorAddress: '0.0.0.0' },
    { headend: 'not-an-ip' },
    { color: 0 },
    { asn: 0 },
    { bindingSid: '192.0.2.1' },
    { segments: '16000' },
    { segments: '2001:db8::1,16000' },
    { segments: '2001:db8::1,'.repeat(165) + '2001:db8::2' },
    { policyName: 'x'.repeat(256) }
])
    assert.throws(
        () => validateBgpLsConfig({ ...cp, ...patch }),
        error => Boolean(error.field)
    );
// Protocol ID, missing headend address, missing descriptor, and inconsistent E flag.
for (const [offset, value] of [
    [4, 6],
    [34, 6],
    [42, 0x2b],
    [46, 0x80]
]) {
    const bad = Buffer.from(fixture);
    bad[offset] = value;
    assert.equal(parseBgpLsNlri(bad, 0, false).route.valid, false, 'invalid field at byte ' + offset);
}
assert.ok(parseBgpLsAttribute(Buffer.from('04b5001000000000000000000000000104b60015', 'hex')).errors.length);
console.log('BGP-LS SR Policy headend, candidate identity, SRv6/MPLS segments and invalid descriptors passed');
