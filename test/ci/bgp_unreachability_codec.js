const assert = require('node:assert/strict');
const { parseBgpPacket, getBgpPacketSummary } = require('../../electron/utils/bgp/bgpPacketParser');
const { parseNlriEntry } = require('../../electron/utils/bgp/addressFamily');
const { createRouteKey } = require('../../electron/utils/bmp/bmpPersistentRouteKey');
const { encodeUnreachabilityNlri: encode } = require('../../electron/utils/bgp/addressFamily/unreachability');
const { normalizeReporters } = require('../../shared/bgpUnreachability.js');

const hex = text => Buffer.from(text, 'hex');
const reporter = { routerId: '198.51.100.1', asn: 65001, reason: 3, timestamp: '1733789400' };
const route = { ip: '192.0.2.0', mask: 24, reporters: [reporter] };

// Independent wire vector from draft-tantsura-idr-unreachability-safi-06 §3.6.1.
const announced = hex('001f18c00002010018c63364010000fde9010002000302000800000000675786d8');
const withdrawn = hex('000418c00002');
assert.deepEqual(encode(route, 1), announced);
assert.deepEqual(encode(route, 1, { withdraw: true }), withdrawn);
assert.deepEqual(encode({ ip: '198.51.100.193', mask: 25 }, 1, { withdraw: true }), hex('000519c6336480'));
assert.deepEqual(encode({ ip: '::', mask: 0 }, 2, { withdraw: true }), hex('000100'));

function tlv(type, value) {
    const head = Buffer.from([type, 0, 0]);
    head.writeUInt16BE(value.length, 1);
    return Buffer.concat([head, value]);
}

function nlri(...reporters) {
    const body = Buffer.concat([hex('18c00002'), ...reporters]);
    const length = Buffer.alloc(2);
    length.writeUInt16BE(body.length);
    return Buffer.concat([length, body]);
}

function mp(type, bytes, afi = 1, nextHop = afi === 1 ? hex('c0000201') : Buffer.alloc(16), safi = 81) {
    const family = Buffer.from([0, afi, safi]);
    const body =
        type === 14
            ? Buffer.concat([family, Buffer.from([nextHop.length]), nextHop, Buffer.alloc(1), bytes])
            : Buffer.concat([family, bytes]);
    return Buffer.concat([Buffer.from([0x90]), tlv(type, body)]);
}

function update(attrs, classic = Buffer.alloc(0)) {
    const attributes = Buffer.concat(attrs);
    const header = Buffer.alloc(23);
    header.fill(0xff, 0, 16);
    header.writeUInt16BE(header.length + attributes.length + classic.length, 16);
    header[18] = 2;
    header.writeUInt16BE(attributes.length, 21);
    return parseBgpPacket(Buffer.concat([header, attributes, classic]));
}

const bare = tlv(1, hex('cb007109ffffffff'));
const prefixOnly = encode({ ...route, reporters: [] }, 1);
assert.deepEqual(prefixOnly, withdrawn);
const batch = update([mp(14, Buffer.concat([announced, prefixOnly, nlri(bare)]))]);
assert.equal(batch.valid, true, batch.error);
const [first, empty, second] = batch.pathAttributes[0].mpReach.nlri;
assert.deepEqual([first.prefix, first.length, first.reporters], ['192.0.2.0', 24, [reporter]]);
assert.deepEqual([empty.prefix, empty.length, empty.reporters], ['192.0.2.0', 24, []]);
assert.deepEqual(empty.warnings, []);
assert.deepEqual(second.reporters, [{ routerId: '203.0.113.9', asn: 0xffffffff }]);
assert.deepEqual(encode(second, 1), nlri(bare));
assert.match(getBgpPacketSummary(batch), /Reporter 1.*198\.51\.100\.1.*65001.*1733789400/);
assert.equal(update([mp(15, Buffer.alloc(0))]).valid, true);

// Reporter changes and prefix-only withdrawals share a BMP key, separate from unicast.
const key = (nlri, safi = 81) => createRouteKey({ afi: 1, safi, nlri }).keyHex;
assert.equal(key(first), key(second));
assert.equal(key(first), key(empty));
assert.equal(key(first), key(parseNlriEntry(withdrawn, 0, 1, 81, true).route));
assert.notEqual(key(first), key(first, 1));

const maxReporter = { routerId: '203.0.113.9', asn: 0xffffffff, reason: 65535, timestamp: '18446744073709551615' };
const ipv6 = { ip: '2001:db8::7', mask: 65, reporters: [reporter, maxReporter] };
const defaultV6 = encode({ ip: '::', mask: 0, reporters: [] }, 2);
assert.deepEqual(defaultV6, hex('000100'));
assert.deepEqual(update([mp(14, defaultV6, 2)]).pathAttributes[0].mpReach.nlri[0].reporters, []);
for (const withdraw of [false, true]) {
    const splitZeros = { ip: '2001:0:0:1::2', mask: 128, reporters: [reporter] };
    const entry = parseNlriEntry(encode(splitZeros, 2, { withdraw }), 0, 2, 81, withdraw);
    assert.equal(entry.route.prefix, splitZeros.ip);
    const wire = encode(ipv6, 2, { withdraw });
    assert.equal(wire.readUInt16BE(), wire.length - 2);
    if (withdraw) assert.deepEqual(wire, hex('000a4120010db80000000000'));
    const packet = update([mp(withdraw ? 15 : 14, wire, 2)]);
    assert.equal(packet.valid, true, packet.error);
    const attr = packet.pathAttributes[0];
    const [item] = withdraw ? attr.mpUnreach.withdrawnRoutes : attr.mpReach.nlri;
    assert.deepEqual([item.prefix, item.length], ['2001:db8::', 65]);
    assert.deepEqual(item.reporters, withdraw ? undefined : ipv6.reporters);
}

// Unknown, duplicate and damaged TLVs never consume the next NLRI.
const nested = tlv(1, hex('c63364010000fde9ff000101010002000901000200030200080102'));
const badLength = hex('010040abcd');
const damaged = nlri(tlv(22, Buffer.alloc(1)), tlv(1, Buffer.alloc(7)), nested, announced.subarray(6), bare, badLength);
const parsed = update([mp(14, Buffer.concat([damaged, announced]))]);
assert.equal(parsed.valid, true, parsed.error);
const [recovered, next] = parsed.pathAttributes[0].mpReach.nlri;
assert.deepEqual(recovered.reporters, [
    { routerId: reporter.routerId, asn: reporter.asn, reason: 9 },
    reporter,
    ...second.reporters
]);
assert.deepEqual(next.reporters, [reporter]);
assert.ok(recovered.warnings.length);

const noReporter = nlri(tlv(2, Buffer.alloc(8)));
const inspection = update([mp(14, Buffer.concat([noReporter, announced]))]);
assert.equal(inspection.valid, true, inspection.error);
assert.equal(inspection.pathAttributes.length, 1);
assert.equal(inspection.pathAttributes[0].mpReach.nlri.length, 2);
assert.deepEqual(inspection.pathAttributes[0].mpReach.nlri[0].reporters, []);
assert.ok(inspection.warnings.length);
const trailing = update([mp(15, announced)]);
assert.equal(trailing.valid, true);
assert.equal(trailing.pathAttributes[0].mpUnreach.withdrawnRoutes[0].reporters, undefined);
assert.ok(trailing.warnings.length);

// Preserve the requested order, repeated IDs, repeated TLVs, absent fields and explicit zeroes.
const many = [
    ...Array(51).fill(reporter),
    { ...reporter, reason: 0, timestamp: '0' },
    ...second.reporters,
    maxReporter
];
const repeated = encode({ ...route, reporters: many }, 1);
const decoded = update([mp(14, repeated)]);
assert.equal(decoded.valid, true, decoded.error);
const repeatedRoute = decoded.pathAttributes[0].mpReach.nlri[0];
assert.deepEqual(repeatedRoute.reporters, many);
assert.deepEqual(encode(repeatedRoute, 1), repeated);
assert.throws(() => encode({ ...route, reporters: Array(152).fill(reporter) }, 1), /4096/);

// Reject invalid NLRI boundaries (§5.1).
for (const invalid of [
    Buffer.alloc(0),
    hex('00'),
    hex('0000'),
    hex('000318c000'),
    nlri(hex('01')),
    announced.subarray(0, -1),
    hex('000000')
])
    assert.equal(update([mp(14, invalid)]).valid, false);
const invalidMask = Buffer.from(announced);
invalidMask[2] = 33;
const badPrefix = update([mp(14, Buffer.concat([invalidMask, announced]))]);
assert.equal(badPrefix.valid, false);
assert.equal(badPrefix.pathAttributes[0].mpReach.nlri.length, 1);
assert.equal(update([mp(15, hex('00028100'), 2)]).valid, false);
assert.equal(update([mp(14, announced, 25)]).valid, false);
assert.equal(update([mp(14, announced, 1, Buffer.alloc(0))]).valid, false);
assert.equal(update([mp(14, announced, 2, Buffer.alloc(4))]).valid, false);
assert.match(update([mp(14, announced)], hex('00')).error, /another SAFI/);
assert.match(update([mp(14, announced), mp(15, hex('00'), 1, null, 1)]).error, /another SAFI/);

assert.deepEqual(normalizeReporters([{ asn: '65001', reason: '0', timestamp: '' }], { allowLocal: true }), [
    { asn: 65001, reason: 0 }
]);
const local = { routerId: reporter.routerId, localAs: reporter.asn };
assert.deepEqual(normalizeReporters([{ asn: '65002' }], { local }), [{ routerId: local.routerId, asn: 65002 }]);
assert.deepEqual(normalizeReporters([{}, reporter], { local }), [
    { routerId: local.routerId, asn: local.localAs },
    reporter
]);
assert.throws(() => normalizeReporters([{}, {}], { allowLocal: true }), /Reporter 2/);
for (const change of [
    { routerId: '::1' },
    { asn: 0 },
    { asn: 2 ** 32 },
    { reason: 65536 },
    { reason: -1 },
    { timestamp: '18446744073709551616' },
    { timestamp: Number.MAX_SAFE_INTEGER + 1 }
])
    assert.throws(() => normalizeReporters([{ ...reporter, ...change }]), /Reporter 1/);
for (const reporters of [undefined, null, {}]) assert.throws(() => encode({ ...route, reporters }, 1), /Reporter/);
assert.throws(() => encode(route, 2));
assert.throws(() => encode({ ...route, mask: 33 }, 1));
console.log('BGP Unreachability SAFI 81 wire format, repeated Reporter TLVs and error handling passed');
