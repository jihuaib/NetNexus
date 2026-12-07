const assert = require('node:assert/strict');
const { buildSrPolicySequence } = require('../../shared/bgpSrPolicy');

const base = { distinguisher: 1, color: 100, endpoint: '2001:db8::1', count: 6 };
const grid = {
    distinguisher: { mode: 'fixed' },
    color: { mode: 'increment', step: '100', repeat: 3, cycle: 2 },
    endpoint: { mode: 'increment', cycle: 3 }
};
const sequence = buildSrPolicySequence({ ...base, srPolicyPatterns: grid });
assert.deepEqual(
    Array.from({ length: 6 }, (_, i) => sequence.at(i)),
    [100, 200].flatMap(color => [1, 2, 3].map(n => ({ distinguisher: 1, color, endpoint: `2001:db8::${n}` })))
);
assert.throws(() => buildSrPolicySequence({ ...base, srPolicyPatterns: grid, count: 7 }), /第 7 条与第 1 条.*重复/);
assert.throws(() => sequence.at(6), RangeError);
const huge = buildSrPolicySequence({ ...base, distinguisher: 0, count: 2 ** 32 });
assert.equal(huge.at(2 ** 32 - 1).distinguisher, 0xffffffff);
assert.throws(() => buildSrPolicySequence({ ...base, count: 2 ** 32 }), /32 位范围/);
for (const [key, patch] of Object.entries({ step: '-1', repeat: '1.5', cycle: '-1', mode: 'random' })) {
    assert.throws(
        () => buildSrPolicySequence({ ...base, srPolicyPatterns: { color: { mode: 'increment', [key]: patch } } }),
        { field: `srPolicyPatterns.color.${key}` }
    );
}
const endpointStep = (endpoint, step) =>
    buildSrPolicySequence({
        ...base,
        endpoint,
        count: 2,
        srPolicyPatterns: { endpoint: { mode: 'increment', step } }
    });
assert.equal(endpointStep('::ffff', '1').at(1).endpoint, '::1:0');
assert.equal(endpointStep('::1', (1n << 96n).toString()).at(1).endpoint, '0:1::1');
assert.throws(() => endpointStep('feff:ffff:ffff:ffff:ffff:ffff:ffff:ffff', '1'), /组播/);
assert.throws(() => endpointStep('::1', ((1n << 128n) - 1n).toString()), /IPv6 地址范围/);

const base4 = { ...base, addressFamily: 19, endpoint: '192.0.2.254', srPolicyPatterns: grid };
const grid4 = buildSrPolicySequence(base4);
assert.deepEqual(
    Array.from({ length: 6 }, (_, i) => grid4.at(i)),
    [100, 200].flatMap(color =>
        ['192.0.2.254', '192.0.2.255', '192.0.3.0'].map(endpoint => ({ distinguisher: 1, color, endpoint }))
    )
);
assert.throws(() => buildSrPolicySequence({ ...base4, count: 7 }), /第 7 条与第 1 条/);
const increment4 = (endpoint, step, count = 2) =>
    buildSrPolicySequence({
        ...base4,
        endpoint,
        count,
        srPolicyPatterns: { endpoint: { mode: 'increment', step } }
    });
assert.equal(increment4('0.0.0.0', 1).at(1).endpoint, '0.0.0.1');
assert.throws(() => increment4('::', 1), /IPv4/);
assert.throws(() => increment4('255.255.255.254', 1), /广播/);
assert.throws(() => increment4('255.255.255.254', 2), /IPv4 地址范围/);
assert.throws(() => increment4('223.255.255.255', 1), /组播/);
assert.throws(() => increment4('216.0.0.1', 0x8000000, 4), /组播/);
assert.equal(increment4('223.255.255.255', 0x10000001).at(1).endpoint, '240.0.0.0');

// The first collision of unaligned cycles need not repeat the first route.
const unaligned = { distinguisher: { cycle: 3 }, color: { mode: 'increment', repeat: 2, cycle: 2 } };
assert.doesNotThrow(() => buildSrPolicySequence({ ...base, srPolicyPatterns: unaligned, count: 4 }));
assert.throws(() => buildSrPolicySequence({ ...base, srPolicyPatterns: unaligned, count: 5 }), /第 5 条与第 2 条/);

// Compare all small nonaligned hold/cycle combinations with their explicitly expanded keys.
for (let dCycle = 1; dCycle <= 5; dCycle++) {
    for (let cRepeat = 1; cRepeat <= 4; cRepeat++) {
        for (let eRepeat = 1; eRepeat <= 4; eRepeat++) {
            for (let eCycle = 0; eCycle <= 4; eCycle++) {
                const patterns = {
                    distinguisher: { cycle: dCycle },
                    color: { mode: 'increment', repeat: cRepeat, cycle: 3 },
                    endpoint: { mode: 'increment', repeat: eRepeat, cycle: eCycle }
                };
                const keys = new Set();
                for (let i = 0; i < 60; i++) {
                    const e = Math.floor(i / eRepeat);
                    const key = [i % dCycle, Math.floor(i / cRepeat) % 3, eCycle ? e % eCycle : e].join('|');
                    const validate = () => buildSrPolicySequence({ ...base, count: i + 1, srPolicyPatterns: patterns });
                    if (keys.has(key)) {
                        assert.throws(validate, /重复/);
                        break;
                    }
                    keys.add(key);
                    assert.doesNotThrow(validate);
                }
            }
        }
    }
}
console.log('SR Policy per-field generation, cycles, bounds and uniqueness tests passed');
