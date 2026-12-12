const assert = require('node:assert/strict');
const { parseBgpLsNlri } = require('../../electron/utils/bgp/addressFamily/bgpLs');
const { parseBgpLsAttribute } = require('../../electron/utils/bgp/bgpLsAttribute');
const { parseBgpPacket, getBgpPacketSummary } = require('../../electron/utils/bgp/bgpPacketParser');
const { parseBgpPacket: parseTree } = require('../../electron/pktParser/bgpPacketParser');

// Construct the wire values independently of the simulator's encoder.
const hex = text => Buffer.from(text, 'hex');
function tlv(type, ...parts) {
    const value = Buffer.concat(parts);
    const header = Buffer.alloc(4);
    header.writeUInt16BE(type);
    header.writeUInt16BE(value.length, 2);
    return Buffer.concat([header, value]);
}

function update(fields) {
    const attributes = Buffer.concat(
        fields.map(([code, value]) => Buffer.concat([Buffer.from([0x80, code, value.length]), value]))
    );
    const head = Buffer.alloc(23, 0xff);
    head.writeUInt16BE(23 + attributes.length, 16);
    head[18] = 2;
    head.writeUInt16BE(0, 19);
    head.writeUInt16BE(attributes.length, 21);
    return Buffer.concat([head, attributes]);
}

function find(node, name) {
    if (node.name === name) return node;
    for (const child of node.children) {
        const match = find(child, name);
        if (match) return match;
    }
}

const sid = hex('20010db8000100020000000000000003');
const sidText = '2001:db8:1:2::3';
const sidInfo = tlv(518, sid);
const local = tlv(256, tlv(512, hex('0000fde8')), tlv(516, hex('c0000201')), tlv(517, hex('00010001')));
const mt = tlv(263, hex('0002'));
const instance = hex('070001020304050607');
const structure = tlv(1252, hex('30101030'));
const endpoint = tlv(1250, hex('00050080'));
const peer = tlv(1251, hex('6040000000010002c0000202'));
const attributes = Buffer.concat([endpoint, peer, structure]);

for (const vpn of [false, true]) {
    const rd = vpn ? hex('0000fde800000001') : Buffer.alloc(0);
    const family = hex(vpn ? '400448' : '400447');
    const nlri = tlv(6, rd, instance, local, mt, sidInfo);
    const nextHop = hex(vpn ? '0c0000000000000000c000020100' : '04c000020100');
    const reach = Buffer.concat([family, nextHop, nlri]);
    const bytes = update([
        [14, reach],
        [29, attributes]
    ]);
    const packet = parseBgpPacket(bytes);
    assert.ok(packet.valid, packet.error);
    assert.deepEqual(packet.warnings, []);
    const route = packet.pathAttributes[0].mpReach.nlri[0];
    assert.equal(route.lsSid, sidText);
    assert.equal(route.mtId, 2);
    assert.equal(route.protocol, 'BGP');
    assert.equal(route.rd, vpn ? '65000:1' : null);
    assert.equal(route.identifier, '0x0001020304050607');
    assert.ok(route.prefix.includes('BGP Router-ID=192.0.2.1'));
    assert.ok(route.prefix.includes('Member-AS Number=65537'));
    assert.ok(route.prefix.includes('SRv6 SID Information=' + sidText));
    const [behavior, peerNode, layout] = packet.pathAttributes[1].bgpLs;
    assert.equal(behavior.endpointBehaviorName, 'End.X');
    assert.equal(behavior.algorithm, 128);
    assert.equal(peerNode.peerAs, 65538);
    assert.equal(peerNode.peerBgpId, '192.0.2.2');
    assert.equal(peerNode.flags, 0x60);
    assert.equal(peerNode.weight, 64);
    assert.deepEqual(layout.sidStructure, {
        locatorBlockLength: 48,
        locatorNodeLength: 16,
        functionLength: 16,
        argumentLength: 48
    });
    assert.match(getBgpPacketSummary(packet), /SRv6 Endpoint Behavior=End.X/);
    const root = { children: [] };
    assert.equal(parseTree(bytes, root).valid, true);
    const sidNode = find(root, 'TLV 518 (SRv6 SID Information)');
    assert.equal(sidNode.value, sidText);
    assert.deepEqual(bytes.subarray(sidNode.offset, sidNode.offset + sidNode.length), sidInfo);
    assert.equal(find(root, 'Peer BGP Identifier').value, '192.0.2.2');
    const withdrawal = parseBgpPacket(update([[15, Buffer.concat([family, nlri])]]));
    assert.deepEqual(withdrawal.warnings, []);
    assert.deepEqual(withdrawal.pathAttributes[0].mpUnreach.withdrawnRoutes[0], route);
    const missing = parseBgpPacket(update([[14, reach]]));
    assert.equal(missing.valid, true);
    assert.match(missing.warnings.join(), /1250.*1251/);
}

for (const invalid of [
    [sidInfo],
    [local],
    [local, local, sidInfo],
    [local, mt, mt, sidInfo],
    [local, tlv(263, hex('ff')), sidInfo],
    [local, sidInfo, sidInfo],
    [local, tlv(518, sid.subarray(1))],
    [local, sidInfo.subarray(0, -1)]
]) {
    const { route } = parseBgpLsNlri(tlv(6, instance, ...invalid), 0);
    assert.equal(route.valid, false);
    assert.equal(route.lsSid, undefined);
}
const withoutMt = parseBgpLsNlri(tlv(6, instance, local, sidInfo, tlv(65000, hex('beef'))), 0).route;
assert.equal(withoutMt.valid, true);
assert.equal(withoutMt.mtId, undefined);
assert.equal(withoutMt.lsSid, sidText);

const { tlvs } = parseBgpLsAttribute(
    Buffer.concat([
        tlv(266, hex('29082a072c062d05fe01')),
        tlv(267, hex('2d00')),
        tlv(1038, hex('40000000')),
        tlv(1162, hex('8080000000010203'), tlv(999, hex('01')))
    ])
);
assert.deepEqual(
    tlvs[0].msds.map(msd => msd.value),
    [8, 7, 6, 5, 1]
);
assert.match(tlvs[0].display, /Max H.Encaps=6/);
assert.equal(tlvs[1].msds[0].value, 0);
assert.equal(tlvs[2].oFlag, true);
assert.equal(tlvs[3].algorithm, 128);
assert.equal(tlvs[3].metric, 0x010203);
assert.equal(tlvs[3].subTlvs[0].value, '01');

for (const [type, id, neighbor] of [
    [1106, '', undefined],
    [1107, '123456789abc', '1234.5678.9abc'],
    [1108, 'c0000202', '192.0.2.2']
]) {
    const value = tlv(type, hex('000580011000'), hex(id), sid, structure, tlv(1106, hex('ff')));
    const packet = update([[29, value]]);
    const parsed = parseBgpPacket(packet);
    const endX = parsed.pathAttributes[0].bgpLs[0];
    assert.equal(endX.neighborId, neighbor);
    assert.equal(endX.sid, sidText);
    assert.equal(endX.weight, 16);
    assert.equal(endX.subTlvs[0].sidStructure.functionLength, 16);
    assert.equal(endX.subTlvs[1].display, '0xff');
    assert.match(endX.display, /SRv6 SID Structure/);
    const root = { children: [] };
    parseTree(packet, root);
    const node = find(root, 'TLV 1252 (SRv6 SID Structure)');
    assert.deepEqual(packet.subarray(node.offset, node.offset + node.length), structure);
    assert.equal(find(node, 'Argument Length').value, 48);
}

for (const [type, size] of [
    [266, 1],
    [267, 0],
    [1038, 3],
    [1106, 21],
    [1107, 25],
    [1108, 25],
    [1162, 7],
    [1250, 5],
    [1251, 11],
    [1252, 3]
]) {
    assert.ok(parseBgpLsAttribute(tlv(type, Buffer.alloc(size))).errors.length);
}
const malformed = tlv(1106, hex('000500000000'), sid, structure.subarray(0, -1));
assert.ok(parseBgpLsAttribute(malformed).errors.length);
const discard = parseBgpPacket(update([[29, Buffer.concat([endpoint, malformed])]]));
assert.deepEqual(discard.pathAttributes, []);
assert.match(discard.warnings[0], /Discarded BGP-LS Attribute/);
assert.match(parseBgpLsAttribute(tlv(1252, hex('40400001'))).warnings[0], /128 bits/);
console.log('BGP-LS SRv6 SID NLRI, attribute and packet tree parser tests passed');
