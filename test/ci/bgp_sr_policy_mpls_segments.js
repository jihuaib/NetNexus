const assert = require('node:assert/strict');
const { normalizeSrPolicyPath } = require('../../shared/bgpSrPolicy');
const { encodeSrPolicyTunnel, parseSrPolicySubTlvs } = require('../../electron/utils/bgp/addressFamily/srPolicy');

const route = { segmentType: 'mpls', bindingSid: '1048575', segments: ['0', 16000, '1048575'] };
const expected = Buffer.from(
    [
        'c01728',
        '000f0024',
        '0d060000fffff000',
        '80001900',
        '01060000000000ff',
        '0106000003e800ff',
        '01060000fffff0ff'
    ].join(''),
    'hex'
);
assert.deepEqual(normalizeSrPolicyPath(route), { bindingSid: 1048575, segments: [0, 16000, 1048575] });
assert.deepEqual(encodeSrPolicyTunnel(route), expected);
const errors = [];
const [binding, list] = parseSrPolicySubTlvs(expected.subarray(7), errors);
assert.deepEqual(errors, []);
assert.deepEqual([binding.name, binding.value], ['Binding SID', 1048575]);
assert.deepEqual(
    list.subTlvs.map(segment => [segment.type, segment.value]),
    [
        [1, 0],
        [1, 16000],
        [1, 1048575]
    ]
);
for (const value of [-1, 15, 1048576, 3.5])
    assert.throws(() => normalizeSrPolicyPath({ ...route, bindingSid: value }), { field: 'bindingSid' });
for (const value of [-1, '1048576', 1.5])
    assert.throws(() => normalizeSrPolicyPath({ ...route, segments: [16000, value] }), { field: 'segments.1' });
for (const segments of [
    [16000, '2001:db8::1'],
    ['2001:db8::1', 16000]
])
    assert.throws(() => encodeSrPolicyTunnel({ segments }), { field: 'segments.1' });
assert.throws(() => normalizeSrPolicyPath({ segments: [16], segmentType: 'srv6' }), { field: 'segments.0' });
assert.throws(() => normalizeSrPolicyPath({ segments: ['2001:db8::1'], segmentType: 'mpls' }), { field: 'segments.0' });
assert.throws(() => normalizeSrPolicyPath({ segments: [16], segmentType: 'unknown' }), { field: 'segmentType' });
assert.deepEqual(normalizeSrPolicyPath({ segments: [16], bindingSid: '2001:db8::2' }), {
    segments: [16],
    bindingSid: '2001:db8::2'
});
console.log('SR Policy MPLS segment order, MPLS Binding SID, wire bytes, bounds and list-type validation passed');
