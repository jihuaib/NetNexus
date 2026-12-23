const assert = require('node:assert/strict');
const { decodeFrame } = require('../../electron/utils/lldp/codec');

const hex = text => Buffer.from(text.replace(/\s/gu, ''), 'hex');
const entry = (prefix, withdraw = false) => ({ prefix, withdraw });
const single = (...prefixes) => ({ start: true, more: false, periodic: false, prefixes });
const mac = '00:1a:2b:3c:4d:5e';

// Independent vectors A.1–A.5. The example port ID uses the MAC subtype.
const v4 = 'fe0b 48b02d 01 08 00 00 0a000000';
const restored = 'fe0b 48b02d 01 18 00 80 c0a80100';
const v6 = 'fe17 48b02d 02 20 00 00 20010db8 00000000 00000000 00000000';
const immediate = 'fe05 48b02d 00 80';
const periodic = 'fe05 48b02d 00 81';
const header = '0180c200000e 001a2b3c4d5e 88cc 0207 04 001a2b3c4d5e 0407 03 001a2b3c4d5e 0602 0078';
const frame = tlvs => hex(header + tlvs + '0000');
const sample = frame(immediate + v4 + 'fe0b 48b02d 01 0c 00 00 ac100000' + v6);
assert.equal(sample.length, 96);
const peer = decodeFrame(sample);
assert.equal(peer.portId, mac);
assert.deepEqual(peer.update, single(entry('10.0.0.0/8'), entry('172.16.0.0/12'), entry('2001:db8::/32')));
assert.equal(frame(immediate).length, 45);
assert.deepEqual(decodeFrame(frame(immediate)).update, single());
assert.deepEqual(decodeFrame(frame(periodic)).update, { ...single(), periodic: true });
assert.equal(decodeFrame(frame('')).update, undefined);
const changes = [entry('10.0.0.0/8'), entry('192.168.1.0/24', true), entry('2001:db8::/32')];
assert.deepEqual(decodeFrame(frame(immediate + v4 + restored + v6)).update, single(...changes));

const diagnostics = [];
const log = {
    warn: message => diagnostics.push(['warn', message]),
    error: message => diagnostics.push(['error', message])
};
const unknown = 'fe04 48b02d ff fe05 123456 00 81';
assert.equal(decodeFrame(frame(unknown), log).update, undefined);
assert.deepEqual(decodeFrame(frame(immediate + unknown + v4 + v4), log).update, single(changes[0], changes[0]));
assert.deepEqual(diagnostics, []);
// All reserved bits set, host bits nonzero. Only W and the low PDU type bits have meaning.
assert.deepEqual(decodeFrame(frame('fe05 48b02d 00 b1 fe0b 48b02d 01 18 ff ff c0a801ff'), log).update, {
    ...single(changes[1]),
    periodic: true
});
assert.equal(diagnostics.pop()[0], 'warn');
const badPdu = 'fe04 48b02d 00';
assert.equal(decodeFrame(frame(badPdu), log).update, undefined);
assert.equal(diagnostics.pop()[0], 'error');
assert.deepEqual(decodeFrame(frame(badPdu + immediate + v4), log).update, single(changes[0]));
assert.equal(diagnostics.pop()[0], 'error');
for (const invalid of [
    v4,
    unknown + v6,
    badPdu + v4,
    immediate + periodic,
    immediate + 'fe04 48b02d 01',
    periodic + v4 + 'fe04 48b02d 02',
    immediate + v4.replace('01 08', '01 21'),
    periodic + v6.replace('02 20', '02 81'),
    immediate + v4 + v4.replace('00 00 0a', '00 80 0a')
]) {
    diagnostics.length = 0;
    let rejected;
    const reject = (partial, reason) => {
        rejected = { partial, reason };
    };
    assert.equal(decodeFrame(frame(invalid), log, reject), null);
    assert.equal(rejected.partial.chassisId, mac);
    const [level, diagnostic] = diagnostics.pop();
    assert.equal(level, 'error');
    assert.ok(diagnostic.includes(rejected.reason));
    assert.ok(diagnostic.includes('"chassisId":"' + mac + '"'));
    assert.ok(diagnostic.includes('"portId":"' + mac + '"'));
    assert.match(rejected.reason, /丢弃整帧/u);
}

for (const [flags, start, more] of [
    ['c1', true, true],
    ['41', false, true],
    ['01', false, false],
    ['81', true, false]
]) {
    const fragment = frame('fe05 48b02d 00 ' + flags + v4);
    assert.deepEqual(decodeFrame(fragment).update, { periodic: true, start, more, prefixes: [changes[0]] });
}

// IPv4 and IPv6 at both mask length boundaries plus non-byte-aligned prefixes.
for (const [value, expected] of [
    ['fe0b 48b02d 01 00 00 00 ffffffff', '0.0.0.0/0'],
    ['fe0b 48b02d 01 19 00 00 c00002ff', '192.0.2.128/25'],
    ['fe0b 48b02d 01 20 00 00 c00002ff', '192.0.2.255/32'],
    ['fe17 48b02d 02 00 00 00 20010db8 00000000 00000000 00000003', '::/0'],
    ['fe17 48b02d 02 7f 00 00 20010db8 00000000 00000000 00000003', '2001:db8::2/127'],
    ['fe17 48b02d 02 80 00 00 20010db8 00000000 00000000 00000003', '2001:db8::3/128']
]) {
    assert.deepEqual(decodeFrame(frame(immediate + value)).update, single(entry(expected)));
}

// 113 IPv4 TLVs reach the exact 1500-byte LLDPDU limit with these identifiers.
const max = frame(periodic + v4.repeat(113));
assert.equal(max.length, 1514);
const allPrefixes = Array(113).fill(changes[0]);
assert.deepEqual(decodeFrame(max).update.prefixes, allPrefixes);
assert.deepEqual(decodeFrame(Buffer.concat([max, Buffer.alloc(4)])).update.prefixes, allPrefixes);
const tagged = Buffer.concat([max.subarray(0, 12), hex('88a8000181000002'), max.subarray(12)]);
assert.deepEqual(decodeFrame(tagged).update.prefixes, allPrefixes);
for (const tooLong of [Buffer.concat([max, Buffer.alloc(1)]), frame(periodic + v4.repeat(114))]) {
    assert.equal(decodeFrame(tooLong, log), null);
    assert.match(diagnostics.pop()[1], /1500/u);
}
console.log('LLDP prefix TLV decoding, validation and fragment flags tests passed');
