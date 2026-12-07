const assert = require('assert/strict');
const { encodeSrPolicyNlri, encodeSrPolicyTunnel } = require('../../electron/utils/bgp/addressFamily/srPolicy');
const { parseBgpPacket } = require('../../electron/utils/bgp/bgpPacketParser');
const { parseBgpPacket: parseTree } = require('../../electron/pktParser/bgpPacketParser');

const hex = value => Buffer.from(value.replace(/\s+/g, ''), 'hex');
const nlri = hex('c0 deadbeef 0000007b 20010db8000000000000000000000001');
const ipv4Nlri = hex('60 deadbeef 0000007b c0000201');
const expectedTunnel = hex(`
    c0 17 54 000f 0050
    0c 06 0000 000000c8
    14 12 0000 20010db8000000000000000000000004
    80 0031 00
      09 06 0000 00000009
      0d 12 0000 20010db8000000000000000000000002
      0d 12 0000 20010db8000000000000000000000003
`);
const originAsPath = hex('40010100 4002040201fde8');
const noAdvertise = hex('c00804ffffff02');
const target = hex('c01008 0102 c0000201 0000');

function update(attributes) {
    const values = Buffer.concat(attributes);
    const header = Buffer.alloc(23, 0);
    header.fill(0xff, 0, 16);
    header.writeUInt16BE(header.length + values.length, 16);
    header[18] = 2;
    header.writeUInt16BE(values.length, 21);
    return Buffer.concat([header, values]);
}

function mpReach(routes = nlri, nextHop = hex('c0000201'), afi = 2) {
    return Buffer.concat([
        Buffer.from([0x80, 14, 5 + nextHop.length + routes.length, 0, afi, 73, nextHop.length]),
        nextHop,
        Buffer.from([0]),
        routes
    ]);
}

const fields = { distinguisher: 0xdeadbeef, color: 123, endpoint: '2001:db8::1' };
const path = { preference: 200, weight: 9, bindingSid: '2001:db8::4', segments: ['2001:db8::2', '2001:db8::3'] };
assert.deepEqual(encodeSrPolicyNlri(fields), nlri);
assert.deepEqual(encodeSrPolicyTunnel(path), expectedTunnel);
assert.deepEqual(encodeSrPolicyNlri({ ...fields, endpoint: '192.0.2.1' }, 1), ipv4Nlri);
assert.deepEqual(encodeSrPolicyNlri({ ...fields, endpoint: '0.0.0.0' }, 1), hex('60 deadbeef 0000007b 00000000'));
assert.throws(() => encodeSrPolicyNlri(fields, 1), /IPv4/);
assert.throws(() => encodeSrPolicyNlri({ ...fields, endpoint: '192.0.2.1' }, 2), /IPv6/);
for (const endpoint of ['ff02::1', '224.0.0.1', '255.255.255.255', '192.0.2.999']) {
    assert.throws(() => encodeSrPolicyNlri({ ...fields, endpoint }, 1));
}
assert.deepEqual(
    encodeSrPolicyNlri({ distinguisher: 0, color: 0xffffffff, endpoint: '::' }),
    hex('c0 00000000 ffffffff ' + '00'.repeat(16))
);
assert.throws(() => encodeSrPolicyNlri({ ...fields, color: 0 }));
assert.throws(() => encodeSrPolicyNlri({ ...fields, endpoint: 'ff02::1' }));
assert.throws(() => encodeSrPolicyTunnel({ ...path, weight: 0 }));

const packet = update([originAsPath, mpReach(), target, expectedTunnel]);
const decoded = parseBgpPacket(packet);
assert.equal(decoded.valid, true, decoded.error);
const tunnel = decoded.pathAttributes.find(attr => attr.typeCode === 23).tunnelEncapsulation.tlvs[0];
assert.deepEqual(
    tunnel.subTlvs.map(tlv => tlv.value),
    [200, '2001:db8::4', '']
);
assert.deepEqual(
    tunnel.subTlvs[2].subTlvs.map(tlv => tlv.value),
    [9, ...path.segments]
);

function nodesNamed(node, name) {
    return [...(node.name === name ? [node] : []), ...(node.children || []).flatMap(child => nodesNamed(child, name))];
}
const tree = { children: [] };
assert.ok(parseTree(packet, tree).valid);
assert.equal(nodesNamed(tree, 'Distinguisher')[0].value, fields.distinguisher);
assert.equal(nodesNamed(tree, 'Endpoint')[0].value, fields.endpoint);
assert.deepEqual(
    nodesNamed(tree, 'Segment Type B').map(node => node.value),
    path.segments
);

const v6Hop = hex('20010db8000000000000000000000001');
const linkLocal = hex('fe800000000000000000000000000002');
for (const [nextHop, expected] of [
    [hex('c0000201'), '192.0.2.1'],
    [v6Hop, '2001:db8::1'],
    [Buffer.concat([v6Hop, linkLocal]), '2001:db8::1, fe80::2']
]) {
    const wire = update([mpReach(ipv4Nlri, nextHop, 1), target, expectedTunnel]);
    const parsed = parseBgpPacket(wire);
    assert.equal(parsed.valid, true, parsed.error);
    const attrs = parsed.pathAttributes[0].mpReach;
    assert.equal(attrs.nextHop, expected);
    assert.equal(attrs.nlri[0].endpoint, '192.0.2.1');
    const packetTree = { children: [] };
    assert.ok(parseTree(wire, packetTree).valid);
    const [endpoint] = nodesNamed(packetTree, 'Endpoint');
    assert.equal(endpoint.length, 4);
    assert.deepEqual(wire.subarray(endpoint.offset, endpoint.offset + endpoint.length), hex('c0000201'));
}
for (const malformed of [
    nlri,
    ipv4Nlri.subarray(0, -1),
    hex('60 deadbeef 0000007b e0000001'),
    hex('60 deadbeef 0000007b ffffffff'),
    hex('60 deadbeef 00000000 c0000201')
]) {
    assert.equal(parseBgpPacket(update([mpReach(malformed, undefined, 1), noAdvertise, expectedTunnel])).valid, false);
}
assert.equal(parseBgpPacket(update([mpReach(ipv4Nlri), noAdvertise, expectedTunnel])).valid, false);
assert.equal(parseBgpPacket(update([mpReach(ipv4Nlri, Buffer.alloc(8), 1), target, expectedTunnel])).valid, false);
assert.equal(parseBgpPacket(update([mpReach(ipv4Nlri, undefined, 1), target])).valid, false);
assert.equal(parseBgpPacket(update([mpReach(ipv4Nlri, undefined, 1), expectedTunnel])).valid, false);

// The outer attribute and the Segment List use distinct extended-length fields.
const longPath = Array.from({ length: 16 }, (_, i) => `2001:db8::${(i + 1).toString(16)}`);
const extended = encodeSrPolicyTunnel({ segments: longPath });
assert.deepEqual(extended.subarray(0, 12), hex('d0 17 0148 000f 0144 80 0141 00'));
const longPacket = parseBgpPacket(update([mpReach(), noAdvertise, extended]));
assert.equal(longPacket.valid, true, longPacket.error);
assert.deepEqual(
    longPacket.pathAttributes[2].tunnelEncapsulation.tlvs[0].subTlvs[0].subTlvs.map(tlv => tlv.value),
    longPath
);

const invalidNlri = Buffer.from(nlri);
invalidNlri[0] = 191;
const multicast = Buffer.from(nlri);
multicast[9] = 0xff;
const zeroColor = Buffer.from(nlri);
zeroColor.writeUInt32BE(0, 5);
for (const malformed of [invalidNlri, nlri.subarray(0, -1), multicast, zeroColor]) {
    assert.equal(parseBgpPacket(update([mpReach(malformed), noAdvertise, expectedTunnel])).valid, false);
}
assert.equal(parseBgpPacket(update([mpReach(), expectedTunnel])).valid, false);
assert.equal(parseBgpPacket(update([mpReach(), noAdvertise])).valid, false);
assert.equal(parseBgpPacket(update([mpReach(), noAdvertise, hex('c01708 000f0000 000f0000')])).valid, false);
assert.equal(parseBgpPacket(update([mpReach(), noAdvertise, hex('c01704 00080000')])).valid, false);
assert.equal(parseBgpPacket(update([mpReach(), noAdvertise, hex('c01706 000f0002 8000')])).valid, false);
assert.equal(parseBgpPacket(update([mpReach(), noAdvertise, hex('c01709 000f0005 80000200ff')])).valid, false);
assert.equal(parseBgpPacket(update([mpReach(nlri, Buffer.alloc(8)), noAdvertise, expectedTunnel])).valid, false);
console.log('IPv4/IPv6 SR Policy wire codec tests passed');
