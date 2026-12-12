const assert = require('node:assert/strict');
const { parseBgpPacket, getBgpPacketSummary } = require('../../electron/utils/bgp/bgpPacketParser');
const { parseBgpPacket: parsePacketTree } = require('../../electron/pktParser/bgpPacketParser');
const { extCommunitiesBufferToString } = require('../../electron/utils/bgp/bgpEncoding');
const {
    createPathAttributeContext,
    selectPathAttributes
} = require('../../electron/worker/bmp/bmpRoutePathAttributes');

function u16(value) {
    const bytes = Buffer.alloc(2);
    bytes.writeUInt16BE(value);
    return bytes;
}

function attribute(type, hex) {
    const bytes = Buffer.from(hex, 'hex');
    return Buffer.concat([Buffer.from([0xc0, type, bytes.length]), bytes]);
}

function update(attributes) {
    const bytes = Buffer.concat(attributes);
    const body = Buffer.concat([u16(0), u16(bytes.length), bytes, Buffer.from('18cb0071', 'hex')]);
    return Buffer.concat([Buffer.alloc(16, 0xff), u16(body.length + 19), Buffer.from([2]), body]);
}

function treeFor(packet) {
    const tree = { name: 'Packet', offset: 0, length: packet.length, value: '', children: [] };
    const result = parsePacketTree(packet, tree);
    assert.equal(result.valid, true, result.error);
    return tree;
}

function nodes(node) {
    return [node, ...(node.children || []).flatMap(nodes)];
}

function pathAttribute(packet, type) {
    return packet.pathAttributes.find(entry => entry.typeCode === type);
}

// Literal wire fixtures keep these assertions independent from the simulator's
// encoder. Standard values are from the IANA well-known communities registry;
// extended values follow RFC 4360/5668, 7432, 8097, 8214, 8317, 8955, 9012, 9135 and 9830.
const standardCases = [
    { hex: 'fde80064', formatted: '65000:100' },
    { hex: 'ffffff01', formatted: '65535:65281', name: 'NO_EXPORT' },
    { hex: 'ffffff02', formatted: '65535:65282', name: 'NO_ADVERTISE' },
    { hex: 'ffffff03', formatted: '65535:65283', name: 'NO_EXPORT_SUBCONFED' },
    { hex: 'ffffff04', formatted: '65535:65284', name: 'NOPEER' },
    { hex: 'ffff0000', formatted: '65535:0', name: 'GRACEFUL_SHUTDOWN' },
    { hex: 'ffff0001', formatted: '65535:1', name: 'ACCEPT_OWN' },
    { hex: 'ffff0006', formatted: '65535:6', name: 'LLGR_STALE' },
    { hex: 'ffff0007', formatted: '65535:7', name: 'NO_LLGR' },
    { hex: 'ffff029a', formatted: '65535:666', name: 'BLACKHOLE' },
    { hex: '00000000', formatted: '0:0' },
    { hex: 'ffffffff', formatted: '65535:65535' }
];

const extendedCases = [
    { hex: '0002fde800000064', formatted: 'RT 65000:100' },
    { hex: '0102c00002010064', formatted: 'RT 192.0.2.1:100' },
    { hex: '0202000111700064', formatted: 'RT 70000:100' },
    { hex: '0003fde800000065', formatted: 'SOO 65000:101' },
    { hex: '0103c00002010065', formatted: 'SOO 192.0.2.1:101' },
    { hex: '0203000111700065', formatted: 'SOO 70000:101' },
    { hex: '030b000000000064', name: /Color/iu },
    { hex: '4004fde849742400', name: /Bandwidth/iu },
    { hex: '060001000000002a', name: /MAC Mobility/iu },
    { hex: '0601010000003e80', name: /ESI Label/iu },
    { hex: '0602aabbccddeeff', name: /ES.Import/iu },
    { hex: '0603001122334455', name: /Router.*MAC/iu },
    { hex: '4300000000000001', formatted: 'Origin Validation State: NotFound' },
    { hex: '030c000000000008', name: /Encapsulation/iu },
    { hex: '0604000605dc0000', name: /Layer 2 Attributes/iu },
    { hex: '0605010000000000', name: /E-Tree/iu },
    { hex: '0605000000007d00', name: /E-Tree/iu },
    { hex: '8006fde8447a0000', formatted: 'Traffic Rate ID 65000 · 1000 bytes/s' },
    { hex: '800cfde842c80000', formatted: 'Traffic Rate ID 65000 · 100 packets/s' },
    { hex: '800900000000002e', formatted: 'Traffic Marking DSCP 46' },
    { hex: '8008fde800010000', formatted: 'Redirect RT 65000:65536' },
    { hex: '8108c00002010064', formatted: 'Redirect RT 192.0.2.1:100' },
    { hex: '8208000111700064', formatted: 'Redirect RT 70000:100' },
    { hex: '030b800100000064', formatted: 'Color 100 (Flags=0x8001, CO=2)' }
];

const packet = update([
    attribute(8, standardCases.map(entry => entry.hex).join('')),
    attribute(16, extendedCases.map(entry => entry.hex).join('')),
    attribute(5, '00000064')
]);
const originalHex = packet.toString('hex');
const parsed = parseBgpPacket(packet);
assert.equal(parsed.valid, true, parsed.error || parsed.errors?.join('; '));
assert.equal(pathAttribute(parsed, 5).localPref, 100);
assert.equal(parsed.nlri[0].prefix, '203.0.113.0');
assert.equal(packet.toString('hex'), originalHex, 'decoding must not modify received bytes');

const standard = pathAttribute(parsed, 8).communities;
assert.equal(standard.length, standardCases.length);
standardCases.forEach((expected, index) => {
    const entry = standard[index];
    assert.equal(entry.value, parseInt(expected.hex, 16));
    assert.equal(entry.formatted, expected.formatted, 'BMP canonical community values must remain numeric');
    if (expected.name) {
        assert.equal(entry.name, expected.name);
        assert.ok(entry.display.includes(expected.formatted));
        assert.ok(entry.display.includes(expected.name));
        assert.ok(entry.description, 'well-known communities must carry a readable explanation');
    } else {
        assert.ok(!entry.name, 'unassigned/operator-defined values must not gain invented semantics');
    }
});

const extended = pathAttribute(parsed, 16).extCommunities;
assert.equal(extended.length, extendedCases.length);
extendedCases.forEach((expected, index) => {
    const entry = extended[index];
    assert.equal(entry.rawHex, expected.hex);
    assert.equal(entry.type, parseInt(expected.hex.slice(0, 2), 16));
    assert.equal(entry.subType, parseInt(expected.hex.slice(2, 4), 16));
    assert.equal(entry.valueHex, expected.hex.slice(4));
    assert.equal(entry.valid, true);
    assert.equal(entry.recognized, true, `${expected.hex} must decode a supported exact type/subtype`);
    if (expected.formatted) assert.equal(entry.formatted, expected.formatted);
    if (expected.name) assert.match(`${entry.name} ${entry.formatted}`, expected.name);
    assert.equal(extCommunitiesBufferToString(Buffer.from(expected.hex, 'hex')), entry.formatted);
});
assert.equal(extended[13].encapsulation.tunnelType, 8, 'existing VXLAN enrichment must survive shared decoding');
assert.equal(extended[13].encapsulation.tunnelTypeName, 'VXLAN');
assert.equal(extended[0].fields.globalAdministrator, 65000);
assert.equal(extended[0].fields.localAdministrator, 100);
assert.equal(extended[1].fields.globalAdministrator, '192.0.2.1');
assert.equal(extended[2].fields.globalAdministrator, 70000);
assert.equal(extended[6].fields.color, 100);
assert.equal(extended[7].fields.bandwidthBytesPerSecond, 1000000);
assert.equal(extended[7].fields.bandwidthBitsPerSecond, 8000000);
assert.equal(extended[8].fields.sticky, true);
assert.equal(extended[8].fields.sequenceNumber, 42);
assert.equal(extended[9].fields.singleActive, true);
assert.equal(extended[9].fields.label, 1000);
assert.equal(extended[10].fields.esImport, 'aa:bb:cc:dd:ee:ff');
assert.equal(extended[11].fields.macAddress, '00:11:22:33:44:55');
assert.equal(extended[12].fields.validationStateName, 'NotFound');
assert.deepEqual(extended[14].fields, { flags: 6, controlWord: true, primary: true, backup: false, mtu: 1500 });
assert.deepEqual(extended[15].fields, { flags: 1, leaf: true, label: 0 });
assert.deepEqual(extended[16].fields, { flags: 0, leaf: false, label: 2000 });

const summary = getBgpPacketSummary(parsed);
const tree = treeFor(packet);
const treeText = JSON.stringify(tree);
standardCases
    .filter(entry => entry.name)
    .forEach(entry => {
        assert.ok(summary.includes(entry.name), `summary must explain ${entry.name}`);
        assert.ok(treeText.includes(entry.name), `packet tree must explain ${entry.name}`);
    });
extended.forEach((entry, index) => {
    assert.ok(summary.includes(entry.formatted));
    const communityNode = nodes(tree).find(node => node.name === `Extended Community ${index + 1}`);
    assert.ok(communityNode, `packet tree must contain extended community ${index + 1}`);
    assert.equal(communityNode.value, entry.formatted, 'tree and structured parser must agree');
    assert.ok(communityNode.offset >= 0 && communityNode.offset + communityNode.length <= packet.length);
});

function assertWireField(index, name, relativeOffset, length, hex) {
    const communityNode = nodes(tree).find(node => node.name === `Extended Community ${index + 1}`);
    const field = communityNode.children.find(node => node.name === name);
    assert.ok(field, `${extended[index].name} must expose ${name} in its packet tree`);
    assert.equal(field.offset, communityNode.offset + relativeOffset, `${name} must highlight its actual wire bytes`);
    assert.equal(field.length, length);
    assert.equal(packet.subarray(field.offset, field.offset + field.length).toString('hex'), hex);
    return field;
}

// RFC 8214 puts MTU before the final two reserved octets. RFC 8317 has
// separate leaf-indication and leaf-label uses; both preserve their own fields.
assert.equal(assertWireField(14, 'MTU', 4, 2, '05dc').value, 1500);
assert.equal(assertWireField(14, 'Flags', 2, 2, '0006').value, 6);
assert.equal(assertWireField(15, 'Leaf', 2, 1, '01').value, 'Yes');
assert.equal(assertWireField(16, 'MPLS Label', 5, 3, '007d00').value, 2000);
assert.equal(assertWireField(8, 'Sequence Number', 4, 4, '0000002a').value, 42);
assert.equal(assertWireField(9, 'MPLS Label', 5, 3, '003e80').value, 1000);
assert.equal(assertWireField(10, 'ES-Import Route Target', 2, 6, 'aabbccddeeff').value, 'aa:bb:cc:dd:ee:ff');
assert.equal(assertWireField(11, "Router's MAC", 2, 6, '001122334455').value, '00:11:22:33:44:55');
assert.equal(assertWireField(17, 'Traffic Rate ID', 2, 2, 'fde8').value, 65000);
assert.equal(assertWireField(17, 'Traffic Rate (bytes/s)', 4, 4, '447a0000').value, 1000);
assert.equal(assertWireField(18, 'Traffic Rate (packets/s)', 4, 4, '42c80000').value, 100);
assert.equal(assertWireField(19, 'DSCP', 7, 1, '2e').value, 46);
assert.equal(assertWireField(20, 'Local Administrator', 4, 4, '00010000').value, 65536);
assert.equal(assertWireField(21, 'Global Administrator', 2, 4, 'c0000201').value, '192.0.2.1');
assert.equal(assertWireField(22, 'Global Administrator', 2, 4, '00011170').value, 70000);
assert.equal(assertWireField(23, 'Flags', 2, 2, '8001').value, 0x8001);
assert.equal(assertWireField(23, 'Color-Only Type (CO)', 2, 1, '80').value, 2);

// The subtype is scoped by its full type octet. In particular, EVPN 06/02 and
// 06/03 carry MAC addresses, not the RT and SoO administrator encodings.
assert.ok(!extended[10].formatted.startsWith('RT '));
assert.ok(!extended[11].formatted.startsWith('SOO '));
for (const hex of ['9902deadbeef0001', '4303deadbeef0001', '4002deadbeef0001']) {
    const unknownPacket = update([attribute(16, hex), attribute(5, '00000064')]);
    const unknown = parseBgpPacket(unknownPacket);
    assert.equal(unknown.valid, true);
    const entry = pathAttribute(unknown, 16).extCommunities[0];
    assert.equal(entry.recognized, false);
    assert.equal(entry.valid, true, 'an unknown well-formed value is not a malformed attribute');
    assert.equal(entry.rawHex, hex);
    assert.ok(entry.formatted.includes(hex), 'unknown values must remain distinguishable in textual summaries');
    assert.ok(!/^(?:RT|SOO) /u.test(entry.formatted), 'unknown type must not inherit another namespace');
    assert.ok(JSON.stringify(treeFor(unknownPacket)).includes(hex));
    assert.equal(pathAttribute(unknown, 5).localPref, 100);
}

// A malformed community array must not consume the following path attribute or
// silently turn a partial value into a known community.
for (const [type, hex] of [
    [8, 'ffffff'],
    [8, 'fde80064ff'],
    [16, '0602aabbccddee'],
    [16, '0002fde800000064ff']
]) {
    const malformedPacket = update([attribute(type, hex), attribute(5, '00000064')]);
    const malformed = parseBgpPacket(malformedPacket);
    assert.equal(malformed.valid, false);
    assert.equal(pathAttribute(malformed, type).valid, false);
    assert.ok(pathAttribute(malformed, type).errors.some(error => /truncat/iu.test(error)));
    assert.equal(pathAttribute(malformed, 5).localPref, 100, 'next attribute must still parse at its own boundary');
    const malformedTree = { name: 'Packet', offset: 0, length: malformedPacket.length, children: [] };
    assert.doesNotThrow(() => parsePacketTree(malformedPacket, malformedTree));
    nodes(malformedTree).forEach(node => {
        assert.ok(node.offset >= 0 && node.offset + node.length <= malformedPacket.length);
    });
}

// BMP shares and persists the decoded immutable attribute snapshot. Canonical
// values, wire bytes and semantic metadata must all survive JSON transport.
const snapshot = selectPathAttributes(createPathAttributeContext(parsed.pathAttributes));
const restored = JSON.parse(JSON.stringify(snapshot));
assert.equal(pathAttribute({ pathAttributes: restored }, 8).communities[1].formatted, '65535:65281');
assert.equal(pathAttribute({ pathAttributes: restored }, 8).communities[1].name, 'NO_EXPORT');
assert.equal(
    pathAttribute({ pathAttributes: restored }, 16).rawValueHex,
    extendedCases.map(entry => entry.hex).join('')
);
assert.deepEqual(pathAttribute({ pathAttributes: restored }, 16).extCommunities, extended);
assert.equal(Object.isFrozen(snapshot), true);

console.log('Common BGP community parsing, summaries, trees and BMP snapshots tests passed');
