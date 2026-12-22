const assert = require('assert').strict;
const { encodeFrame, decodeFrame } = require('../../electron/utils/lldp/codec');

const hex = value => Buffer.from(value.replace(/\s/g, ''), 'hex');
const ethernet = '0180c200000e 001122334455 88cc';
const identifiers = '0207 04001122334400 0408 054765302f302f31'; // MAC and Ge0/0/1
const mandatory = identifiers + ' 0602 0078';
const options = [
    '0806 75706c696e6b', // uplink
    '0a05 73772d3031', // sw-01
    '0c04 436f7265', // Core
    '0e04 001c 0014', // WLAN AP supported but disabled
    '100c 05 01 c000020a 02 0000000a 00', // IPv4, ifIndex 10
    'fe06 0080c2 01 000a' // Organization-specific TLV
].join(' ');

// Build a switch advertisement independently of the encoder.
const sample = hex(ethernet + mandatory + options + '0000');
const neighbor = decodeFrame(sample);
assert.deepEqual(neighbor, {
    id: '04001122334400:054765302f302f31',
    sourceMac: '00:11:22:33:44:55',
    chassisSubtype: 4,
    chassisId: '00:11:22:33:44:00',
    portSubtype: 5,
    portId: 'Ge0/0/1',
    ttl: 120,
    portDescription: 'uplink',
    systemName: 'sw-01',
    systemDescription: 'Core',
    capabilities: ['Bridge', 'Router'],
    managementAddress: '192.0.2.10'
});
for (const tag of ['8100 000a', '88a8 0001 8100 600a']) {
    const tagged = Buffer.concat([sample.subarray(0, 12), hex(tag), sample.subarray(12)]);
    assert.deepEqual(decodeFrame(tagged), neighbor);
}
const other = decodeFrame(hex(ethernet + '0206 0501 c0000201 0407 03 001122334455 0602 ffff 0000'));
assert.equal(other.chassisId, '192.0.2.1');
assert.equal(other.portId, '00:11:22:33:44:55');
assert.equal(other.ttl, 65535);

const config = {
    sourceMac: neighbor.sourceMac,
    chassisId: neighbor.chassisId,
    portId: neighbor.portId,
    systemName: neighbor.systemName,
    managementAddress: neighbor.managementAddress,
    deviceType: 'bridge',
    ttl: 120
};
assert.deepEqual(
    encodeFrame(config),
    hex(ethernet + mandatory + '0a05 73772d3031 0e04 0004 0004 100c 05 01 c000020a 01 00000000 00 0000')
);
const shutdown = encodeFrame(config, 0);
assert.deepEqual(shutdown, Buffer.concat([hex(ethernet + identifiers + '0602 0000 0000')], 60));
assert.equal(decodeFrame(shutdown).id, neighbor.id);
assert.equal(decodeFrame(shutdown).ttl, 0);
const moved = decodeFrame(encodeFrame({ ...config, sourceMac: '02-AB-CD-EF-01-02' }));
assert.equal(moved.sourceMac, '02:ab:cd:ef:01:02');
assert.equal(moved.id, neighbor.id);
const changedSubtype = decodeFrame(hex(ethernet + mandatory.replace('0547', '0747') + '0000'));
assert.equal(changedSubtype.portId, neighbor.portId);
assert.notEqual(changedSubtype.id, neighbor.id);

for (const [deviceType, capability] of Object.entries({
    station: 'Station',
    bridge: 'Bridge',
    phone: 'Telephone',
    wlan: 'WLAN AP',
    router: 'Router'
})) {
    const advertised = {
        ...config,
        deviceType,
        portId: '上'.repeat(85), // 256 octets including the subtype, exercises the 9th length bit.
        managementAddress: '2001:db8::20',
        systemDescription: '测试设备',
        portDescription: '上联'
    };
    const received = decodeFrame(encodeFrame(advertised));
    assert.deepEqual(received.capabilities, [capability]);
    for (const key of ['portId', 'managementAddress', 'systemDescription', 'portDescription']) {
        assert.equal(received[key], advertised[key]);
    }
}

for (const overrides of [
    { sourceMac: 'ff:ff:ff:ff:ff:ff' },
    { chassisId: '00:00:00:00:00:00' },
    { chassisId: 'invalid' },
    { portId: ' ' },
    { systemName: '交'.repeat(86) },
    { managementAddress: '192.0.2.300' },
    { deviceType: 'unknown' },
    { ttl: 65536 },
    { ttl: 0.5 },
    { ttl: -1 }
]) {
    assert.throws(() => encodeFrame({ ...config, ...overrides }));
}

for (let length = 0; length < sample.length; length++) {
    assert.equal(decodeFrame(sample.subarray(0, length)), null, `truncated to ${length} bytes`);
}
for (const pdu of [
    '0000',
    identifiers + '0000',
    mandatory.replace('0207', '0407'),
    mandatory.replace('0400', '0000'),
    mandatory.replace('0207 0400', '0206 04'),
    identifiers + '0601 78',
    mandatory + '0602 0000',
    mandatory + '0bff 00',
    mandatory + '0001 00'
]) {
    assert.equal(decodeFrame(hex(ethernet + pdu + '0000')), null, pdu);
}
assert.equal(decodeFrame(null), null);
assert.equal(decodeFrame(hex(ethernet.replace('88cc', '0800') + mandatory + '0000')), null);
assert.equal(decodeFrame(hex(ethernet.replace('0180c200000e', 'ffffffffffff') + mandatory + '0000')), null);
assert.equal(decodeFrame(Buffer.concat([sample, Buffer.alloc(1600)])), null);
console.log('LLDP frame codec tests passed');
