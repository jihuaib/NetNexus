const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const {
    parseStandardCommunity,
    parseExtendedCommunity,
    getBgpTunnelTypeName
} = require('../../shared/bgpCommunityParser');

for (const value of [0, 0x7fffffff, 0x80000000, 0xffffffff]) {
    const decoded = parseStandardCommunity(value);
    assert.equal(decoded.value, value, 'community decoding must remain unsigned across the high bit');
    assert.equal(parseStandardCommunity(decoded.formatted).value, value);
    assert.equal(decoded.rawHex.length, 8);
}
for (const input of [0xffffff01, '65535:65281', 'no-export', Uint8Array.from([255, 255, 255, 1])]) {
    const decoded = parseStandardCommunity(input);
    assert.equal(decoded.formatted, '65535:65281', 'display names must not replace stored canonical values');
    assert.equal(decoded.name, 'NO_EXPORT');
    assert.match(decoded.display, /NO_EXPORT/);
}
assert.equal(parseStandardCommunity('no-peer').name, 'NOPEER');
assert.equal(parseStandardCommunity('65000:7').recognized, false);
for (const invalid of [null, undefined, -1, 0x100000000, 1.5, NaN, Infinity, '65536:1', '1:65536', '1:-1', 'invalid']) {
    assert.throws(() => parseStandardCommunity(invalid));
}
for (const invalid of ['', '0002fde8000000', '0002fde80000006400', 'not-hex', [0, 2, 255], Array(8).fill(-1)]) {
    assert.throws(() => parseExtendedCommunity(invalid));
}

// These share the RT/SOO subtype octets but belong to different namespaces.
assert.equal(parseExtendedCommunity('0602001122334455').kind, 'esImport');
assert.equal(parseExtendedCommunity('0603001122334455').kind, 'routerMac');
for (const raw of [
    '4002fde800000064',
    '4303fde800000064',
    '9902fde800000064',
    '0008fde800000064',
    '8106fde8447a0000'
]) {
    const decoded = parseExtendedCommunity(raw);
    assert.equal(decoded.recognized, false);
    assert.equal(decoded.valid, true, 'unrecognized well-formed communities must remain inspectable');
    assert.match(decoded.formatted, new RegExp(raw));
    assert.equal(decoded.rawHex, raw);
}

for (const [header, field] of [
    ['8006', 'rateBytesPerSecond'],
    ['800c', 'ratePacketsPerSecond']
]) {
    const negative = parseExtendedCommunity(`${header}fde8bf800000`);
    assert.equal(negative.fields[field], 0, 'RFC 8955 treats a negative rate as zero');
    assert.ok(negative.warnings.length);
    assert.equal(parseExtendedCommunity(`${header}fde83f000000`).fields[field], 0.5);
    const invalid = parseExtendedCommunity(`${header}fde87fc00000`);
    assert.equal(invalid.valid, false);
    assert.equal(JSON.parse(JSON.stringify(invalid)).fields[field], 'NaN');
}
assert.equal(parseExtendedCommunity('8009ffffffffffee').fields.dscp, 46, 'ignore all reserved marking bits');
assert.deepEqual(parseExtendedCommunity('030b000100000064').fields, { flags: 1, colorOnly: 0, color: 100 });
assert.deepEqual(parseExtendedCommunity('030bffff00000064').fields, { flags: 65535, colorOnly: 3, color: 100 });

// RFC 10005 permits zero and both transitivity variants; non-finite and
// negative wire values must remain explicit diagnostics after JSON transport.
for (const type of ['00', '40']) {
    assert.equal(parseExtendedCommunity(`${type}04fde800000000`).valid, true);
    const bandwidth = parseExtendedCommunity(`${type}04fde849742400`);
    assert.equal(bandwidth.fields.bandwidthBytesPerSecond, 1000000);
    assert.equal(bandwidth.fields.bandwidthBitsPerSecond, 8000000);
}
for (const [word, value] of [
    ['7fc00000', 'NaN'],
    ['7f800000', 'Infinity'],
    ['ff800000', '-Infinity']
]) {
    const decoded = parseExtendedCommunity(`4004fde8${word}`);
    assert.equal(decoded.valid, false);
    assert.equal(JSON.parse(JSON.stringify(decoded)).fields.bandwidthBytesPerSecond, value);
    assert.ok(decoded.errors.length > 0);
}
assert.equal(parseExtendedCommunity('4004fde8bf800000').valid, false);

for (const [raw, name] of [
    ['030c000000000000', 'Reserved'],
    ['030c000000000006', 'MPLS-in-IP tunnel with IPsec Transport Mode'],
    ['030c000000000012', 'Cloud Security'],
    ['030c00000000001c', 'ESP-Protected-Payload'],
    ['030c00000000ffff', 'Unknown (65535)']
]) {
    const community = parseExtendedCommunity(raw);
    assert.equal(community.kind, 'encapsulation');
    assert.equal(community.fields.tunnelTypeName, name, 'legacy route snapshots must retain known tunnel names');
    assert.equal(community.rawHex, raw);
}
assert.equal(getBgpTunnelTypeName(6), 'MPLS-in-IP tunnel with IPsec Transport Mode');
assert.equal(getBgpTunnelTypeName(65535), 'Unknown (65535)');

const unknownRedundancy = parseExtendedCommunity('0601020000003e80');
assert.equal(unknownRedundancy.fields.label, 1000);
assert.equal(unknownRedundancy.fields.redundancyMode, 'Unknown(2)');
assert.equal(unknownRedundancy.fields.singleActive, undefined);
assert.equal(parseExtendedCommunity('0601000000000030').fields.label, 3);
const l2 = parseExtendedCommunity('0604000705dc0000');
assert.equal(l2.fields.mtu, 1500);
assert.equal(l2.fields.controlWord, true);
assert.equal(l2.fields.primary, true);
assert.equal(l2.fields.backup, true);
const eTree = parseExtendedCommunity('0605000000003e80');
assert.equal(eTree.fields.leaf, false);
assert.equal(eTree.fields.label, 1000);
assert.equal(eTree.formatted.includes('Root'), false, 'an unset leaf indication also appears on EAD-ES routes');

// Stored route snapshots are decoded in the renderer without Node globals.
const sandbox = { module: { exports: {} } };
vm.runInNewContext(fs.readFileSync(path.join(__dirname, '../../shared/bgpCommunityParser.js'), 'utf8'), sandbox);
assert.equal(sandbox.module.exports.parseExtendedCommunity('hex:030b000000000064').fields.color, 100);
assert.equal(sandbox.module.exports.parseStandardCommunity('blackhole').formatted, '65535:666');

console.log('Shared BGP community decoding and browser-safe diagnostics tests passed');
