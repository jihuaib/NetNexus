const assert = require('node:assert/strict');
const { buildNlriSequence, getNlriFields, getNlriRouteKey, compileNlriRule } = require('../../shared/bgpNlriSequence');

const rows = config => {
    const sequence = buildNlriSequence(config);
    return Array.from({ length: sequence.count }, (_, index) => sequence.at(index));
};
const unicast = { addressFamily: 1, prefix: '10.0.0.255', mask: 24, count: 6 };
const paths = {
    ...unicast,
    nlriPatterns: { prefix: { mode: 'increment', step: 1, repeat: 3 } },
    nlriRules: [{ type: 'addPath', mode: 'increment', start: 100, step: 2, cycle: 3 }]
};
assert.deepEqual(
    rows(paths).map(r => [r.ip, r.pathId]),
    [
        ['10.0.0.0', 100],
        ['10.0.0.0', 102],
        ['10.0.0.0', 104],
        ['10.0.1.0', 100],
        ['10.0.1.0', 102],
        ['10.0.1.0', 104]
    ]
);
assert.throws(
    () => buildNlriSequence({ ...paths, count: 7, nlriPatterns: { prefix: { mode: 'fixed' } } }),
    /第 4 条与第 1 条/
);
assert.throws(
    () =>
        buildNlriSequence({
            ...paths,
            nlriRules: [{ type: 'addPath', mode: 'increment', start: 0xffffffff, step: 1 }]
        }),
    /超出/
);
assert.deepEqual(
    rows({ ...unicast, nlriRules: [{ type: 'addPath', mode: 'fixed', count: 2 }] }).map(r => [r.ip, r.pathId]),
    [
        ['10.0.0.0', 0],
        ['10.0.0.0', 1],
        ['10.0.1.0', 0],
        ['10.0.1.0', 1],
        ['10.0.2.0', 0],
        ['10.0.2.0', 1]
    ]
);
assert.deepEqual(
    rows({ ...unicast, count: 2, mask: 'unused', nlriPatterns: { mask: { mode: 'list', values: [24, 26] } } }).map(
        r => [r.ip, r.mask]
    ),
    [
        ['10.0.0.0', 24],
        ['10.0.1.192', 26]
    ]
);
assert.throws(
    () =>
        buildNlriSequence({
            ...unicast,
            count: 2,
            nlriPatterns: { prefix: { mode: 'list', values: ['10.0.0.1', '10.0.0.2'] } }
        }),
    /NLRI 重复/
);
const vpn = {
    ...unicast,
    addressFamily: 4,
    nlriPatterns: { prefix: { mode: 'fixed' } },
    nlriRules: [
        { type: 'label', mode: 'list', values: [17, 19], repeat: 2 },
        { type: 'rd', mode: 'increment', base: '192.0.2.1', start: 6, step: -1 }
    ]
};
assert.deepEqual(
    rows(vpn).map(r => r.rd),
    [6, 5, 4, 3, 2, 1].map(n => '192.0.2.1:' + n)
);
assert.deepEqual(
    rows(vpn).map(r => r.label),
    [17, 17, 19, 19, 17, 17]
);
assert.throws(
    () => buildNlriSequence({ ...vpn, nlriRules: [{ type: 'rd', mode: 'fixed', value: '1:1' }, vpn.nlriRules[0]] }),
    /重复/
);
const sample = { mode: 'random', min: 300, max: 999, repeat: 2, cycle: 3 };
const left = compileNlriRule({ type: 'dqpn', ...sample }, { nlriSeed: 123 }, 20);
const right = compileNlriRule({ type: 'dqpn', ...sample }, { nlriSeed: 123 }, 20);
for (const i of [9, 0, 3, 11, 5, 18, 4, 2, 7]) {
    assert.equal(left.at(i), right.at(i));
    assert.equal(left.at(i), left.at(i % 6));
    assert.equal(left.at(i), left.at(i - (i % 2)));
    assert.ok(left.at(i) >= 300 && left.at(i) <= 999);
}
const wide = buildNlriSequence({
    addressFamily: 2,
    mask: 128,
    prefix: '::1',
    count: 2 ** 48,
    nlriPatterns: { prefix: { repeat: 16 } },
    nlriRules: [{ type: 'addPath', mode: 'increment', start: 0, cycle: 16 }]
});
assert.equal(wide.at(wide.count - 1).pathId, 15);
assert.equal(wide.count, 2 ** 48);
const qp = {
    addressFamily: 9,
    prefix: '2001:db8::fffe',
    mask: 128,
    ipRangeStartBit: 112,
    ipGenerationMode: 'rangeIncrement',
    nlriPatterns: { prefix: { mode: 'rangeIncrement', repeat: 2 } },
    nlriRules: [{ type: 'dqpn', mode: 'list', values: [4, 7] }],
    count: 4
};
assert.deepEqual(
    rows(qp).map(row => [row.ip, row.dqpn]),
    [
        ['2001:db8::fffe', 4],
        ['2001:db8::fffe', 7],
        ['2001:db8::ffff', 4],
        ['2001:db8::ffff', 7]
    ]
);
assert.throws(() => buildNlriSequence({ ...qp, count: 5 }), /超出低位/);
assert.throws(
    () =>
        buildNlriSequence({ ...qp, nlriPatterns: { ...qp.nlriPatterns, mask: { mode: 'list', values: [128, 128] } } }),
    /区间递增/
);
const evpn = {
    addressFamily: 3,
    routeType: 2,
    count: 2,
    encapsulationType: 'mpls',
    macAddress: '02:00:00:00:00:01',
    ipAddress: '2001:db8::1',
    nlriRules: [
        { type: 'rd', value: '1:1' },
        { type: 'label', value: 16 }
    ],
    nlriPatterns: {
        macAddress: { mode: 'fixed' },
        ipAddress: { mode: 'fixed' },
        ethernetTagId: { mode: 'increment', step: 7 }
    }
};
assert.deepEqual(
    rows(evpn).map(row => row.ethernetTagId),
    [0, 7]
);
assert.throws(
    () =>
        buildNlriSequence({
            ...evpn,
            nlriPatterns: {
                ...evpn.nlriPatterns,
                ethernetTagId: { mode: 'fixed' },
                esi: { mode: 'increment', step: 1 }
            }
        }),
    /重复/
);
assert.equal(
    getNlriFields({ ...evpn, routeType: 3 }).some(f => f.key === 'label'),
    false
);
const leaf = {
    addressFamily: 6,
    routeType: 4,
    count: 2,
    originatingRouterIp: '192.0.2.1',
    nlriPatterns: {
        leafRouteKey: { mode: 'list', values: ['020c00000064000000010000ffff', '020c00000064000000020000ffff'] },
        originatingRouterIp: { mode: 'fixed' }
    }
};
assert.equal(rows(leaf)[1].leafRouteKey, '020c00000064000000020000ffff');
assert.throws(
    () => buildNlriSequence({ ...leaf, nlriPatterns: { leafRouteKey: { mode: 'list', values: ['02ff01'] } } }),
    /Route Key/
);
const longLeafKey = '02ee' + '01'.repeat(238);
const ipv6Leaf = {
    ...leaf,
    addressFamily: 7,
    nlriPatterns: {
        leafRouteKey: { mode: 'list', values: [longLeafKey, '020c00000064000000010000ffff'] },
        originatingRouterIp: { mode: 'list', values: ['192.0.2.1', '2001:db8::1'] }
    }
};
assert.equal(rows(ipv6Leaf)[1].originatingRouterIp, '2001:db8::1');
assert.throws(
    () =>
        buildNlriSequence({
            ...ipv6Leaf,
            nlriPatterns: { ...ipv6Leaf.nlriPatterns, originatingRouterIp: { mode: 'list', values: ['2001:db8::1'] } }
        }),
    /Route Key.*255/
);
for (const type of [1, 2, 3, 5, 6, 7]) {
    const cfg = {
        addressFamily: 6,
        routeType: type,
        count: 3,
        sourceAs: 65001,
        sourceIp: '192.0.2.2',
        groupIp: '239.1.1.1',
        originatingRouterIp: '192.0.2.1',
        rd: '65000:1',
        nlriPatterns: { rd: { mode: 'increment', step: 10 } }
    };
    assert.deepEqual(
        rows(cfg).map(r => r.rd),
        ['65000:1', '65000:11', '65000:21']
    );
}
const base = { addressFamily: 8, count: 1, prefix: '192.0.2.1', mask: 32 };
const withDqpn = { ...base, nlriRules: [{ type: 'dqpn', mode: 'fixed', value: 0 }] };
assert.notEqual(getNlriRouteKey(base, rows(base)[0]), getNlriRouteKey(withDqpn, rows(withDqpn)[0]));
assert.equal(buildNlriSequence(base).vector(rows(withDqpn)[0]), null);
const zeroEsi = '00:00:00:00:00:00:00:00:00:00';
const nonzeroEsi = '01:01:02:03:04:05:06:00:00:00';
const route5 = {
    ...evpn,
    routeType: 5,
    prefix: '192.0.2.0',
    mask: 24,
    nlriPatterns: {
        esi: { mode: 'list', values: [zeroEsi, nonzeroEsi] },
        gatewayIp: { mode: 'list', values: ['0.0.0.0', '192.0.2.253'] }
    }
};
assert.throws(() => buildNlriSequence(route5), /第 2 条 NLRI.*Gateway IP/);
assert.doesNotThrow(() =>
    buildNlriSequence({
        ...route5,
        nlriPatterns: { ...route5.nlriPatterns, gatewayIp: { mode: 'list', values: ['192.0.2.253', '0.0.0.0'] } }
    })
);
const route4 = {
    ...evpn,
    routeType: 4,
    originatingRouterIp: '192.0.2.1',
    nlriRules: [{ type: 'rd', value: '192.0.2.1:1' }],
    nlriPatterns: {
        esi: { mode: 'list', values: [nonzeroEsi, '04:01:02:03:04:05:06:00:00:00'] }
    }
};
assert.throws(() => buildNlriSequence(route4), /第 2 条 NLRI.*ES-Import RT/);
assert.doesNotThrow(() => buildNlriSequence({ ...route4, esImportRt: '01:02:03:04:05:06' }));
const route1 = {
    ...evpn,
    routeType: 1,
    esi: nonzeroEsi,
    ethernetTagId: 0xfffffffe,
    nlriPatterns: {},
    nlriRules: [
        { type: 'rd', value: '192.0.2.1:1' },
        { type: 'label', mode: 'list', values: [16, 0] }
    ]
};
assert.doesNotThrow(() => buildNlriSequence(route1));
assert.throws(
    () => buildNlriSequence({ ...route1, nlriRules: [route1.nlriRules[0], { type: 'label', value: 16 }] }),
    /第 2 条 NLRI.*Label/
);
assert.throws(
    () => buildNlriSequence({ ...route1, nlriRules: [{ type: 'rd', value: '65000:1' }, route1.nlriRules[1]] }),
    /第 2 条 NLRI.*RD/
);
const mixedEvpn = {
    ...route1,
    encapsulationType: 'srv6',
    ethernetTagId: 0xffffffff,
    nlriPatterns: { ethernetTagId: { mode: 'list', values: [0xffffffff, 123] } },
    nlriRules: [route1.nlriRules[0], { type: 'srv6L2', mode: 'fixed', endpointBehavior: 24, value: '::' }]
};
assert.throws(() => buildNlriSequence(mixedEvpn), /第 2 条 NLRI.*per-EVI/);
const names = rd => ({ ...unicast, rd, count: 1 });
assert.equal(buildNlriSequence(names('00:000')).linear.signature, buildNlriSequence(names('0:0')).linear.signature);
assert.notEqual(buildNlriSequence(names('blue')).linear.signature, buildNlriSequence(names('green')).linear.signature);
const leafSequence = buildNlriSequence({ ...leaf, rd: '1:1' });
assert.equal(getNlriRouteKey(leaf, { ...leafSequence.at(0), rd: '9:9' }), getNlriRouteKey(leaf, leafSequence.at(0)));
assert.equal(wide.linearRepeat, 16);
assert.equal(wide.linear.count, BigInt(wide.count) / 16n);
console.log('Shared NLRI field counters, route identity, address bounds, indexed previews and total Count passed');
