const assert = require('node:assert/strict');
const path = require('node:path');
const Module = require('node:module');
const esbuild = require('esbuild');
const BgpRoute = require('../../electron/worker/bgp/bgpRoute');
const BgpWorker = require('../../electron/worker/bgp/bgpWorker');

const filename = path.resolve(__dirname, '../../src/utils/bgp/routeDetail.js');
const helper = new Module(filename, module);
helper._compile(
    esbuild.buildSync({ entryPoints: [filename], bundle: true, platform: 'node', write: false }).outputFiles[0].text,
    filename
);
const { getBgpRouteAttributeCards: cards } = helper.exports;
const items = card => card.items.map(item => item.value);
const values = groups => groups.flatMap(group => [...items(group), ...group.tags]).flat();
const custom = 'c06301ff800904c0000201aabb';
const pathAttributes = [
    { type: 'med', value: 0 },
    { type: 'asPath', value: '', prependLocalAs: false },
    { type: 'aggregator', value: { as: 4294967295, ip: '192.0.2.254' } },
    { type: 'clusterList', value: ['192.0.2.2', '192.0.2.1', '192.0.2.2'] },
    { type: 'med', value: 7 },
    { type: 'originatorId', value: '192.0.2.3' },
    { type: 'atomicAggregate', value: true },
    { type: 'extendedCommunities', value: ['rt:65000:100', 'hex:030c000000000008', 'color:1:100', 'ovs:2'] },
    { type: 'custom', value: custom },
    { type: 'custom', value: '8009020001' },
    { type: 'custom', value: 'ff' }
];

const route = new BgpRoute({ afi: 1, safi: 1 });
Object.assign(route, { ip: '192.0.2.0', mask: 24 });
const attr = { attributePolicy: 'configured', pathAttributes };
const instance = {
    routeMap: new Map([['0:0|0|192.0.2.0|24', route]]),
    getRouteAttr: () => attr,
    getRouteAttrEntry: () => null
};
let detail;
BgpWorker.prototype.getRouteDetail.call(
    {
        bgpInstanceMap: new Map([['0|1|1', instance]]),
        messageHandler: { sendSuccessResponse: (_id, data) => (detail = data) }
    },
    1,
    { addressFamily: 1, route }
);
const display = cards(detail);
assert.deepEqual(
    display.slice(0, 7).map(group => group.title),
    ['MED', 'AS Path', 'Aggregator', 'Cluster List', 'MED', 'Originator ID', 'Atomic Aggregate']
);
assert.deepEqual(items(display[0]), ['0']);
assert.deepEqual(items(display[1]), ['空 AS 路径', 'AS_SEQUENCE', '否']);
const paths = cards({
    pathAttributes: [1, 2, 3, 4].map(segmentType => ({ type: 'asPath', value: '65000 65001', segmentType }))
});
assert.deepEqual(paths.map(items), [
    ['{65000, 65001}', 'AS_SET'],
    ['65000 → 65001', 'AS_SEQUENCE'],
    ['(65000 → 65001)', 'AS_CONFED_SEQUENCE'],
    ['[65000, 65001]', 'AS_CONFED_SET']
]);
const mixed = cards({
    pathAttributes: [
        {
            type: 'asPath',
            segments: [
                { type: 3, asNumbers: [65003] },
                { type: 2, asNumbers: [100, 200] },
                { type: 1, asNumbers: [123, 456] },
                { type: 4, asNumbers: [65004] }
            ]
        }
    ]
});
assert.equal(mixed.length, 1);
assert.deepEqual(items(mixed[0]), [
    '(65003) → 100 → 200 → {123, 456} → [65004]',
    '65003',
    '100 200',
    '123 456',
    '65004'
]);
assert.match(mixed[0].items[1].label, /AS_CONFED_SEQUENCE/);
assert.deepEqual(items(display[2]), ['4294967295', '192.0.2.254']);
assert.deepEqual(items(display[3]), [['192.0.2.2', '192.0.2.1', '192.0.2.2']]);
assert.equal(new Set(display.map(group => group.key)).size, display.length);
assert.ok(values(display).includes('65000:100'));
assert.ok(values(display).some(value => value.includes('VXLAN')));
assert.ok(values(display).includes('Color 100 (Flags=0x4000, CO=1)'));
const reservedColor = cards({ extendedCommunities: ['color:3:4294967295'] });
assert.ok(values(reservedColor).includes('Color 4294967295 (Flags=0xc000, CO=3)'));
assert.ok(values(display).includes('Invalid'));
assert.equal(display.find(group => group.title.includes('99')).raw, 'c06301ff');
assert.ok(
    display.some(group => group.raw === 'aabb'),
    'the truncated tail of a custom block is retained'
);
assert.ok(display.some(group => group.items.some(item => item.value === '192.0.2.1')));
const customGroups = display.filter(group => group.raw);
assert.equal(customGroups.at(-2).raw, '8009020001');
assert.equal(customGroups.at(-1).raw, 'ff');
assert.deepEqual(items(display.find(group => group.key === 'route-encoding')), ['0']);
assert.deepEqual(detail.pathAttributes, pathAttributes);
assert.deepEqual(cards({ pathAttributes: [], asPath: '', med: 0 }), []);

const policies = cards({
    pathAttributes: [
        {
            type: 'extendedCommunities',
            value: [
                'bandwidth:65000:125000000',
                'bandwidth-transitive:65000:125000000',
                'traffic-rate:65000:1000',
                'traffic-rate-packets:65000:100',
                'traffic-marking:46',
                'redirect:192.0.2.1:100',
                'mac-mobility:1:100',
                'router-mac:00:11:22:33:44:55'
            ]
        }
    ]
});
assert.deepEqual(items(policies[0]), ['65000', '125000000', '1000000000', '否']);
assert.deepEqual(items(policies[1]), ['65000', '125000000', '1000000000', '是']);
assert.deepEqual(
    policies.slice(2).flatMap(group => group.tags),
    [
        'Traffic Rate ID 65000 · 1000 bytes/s',
        'Traffic Rate ID 65000 · 100 packets/s',
        'Traffic Marking DSCP 46',
        'Redirect RT 192.0.2.1:100',
        'MAC Mobility sequence 100 (Sticky)',
        'EVPN Router MAC 00:11:22:33:44:55'
    ]
);

const older = cards({
    addressFamily: 9,
    origin: 0,
    asPath: '65000 65001',
    rt: '65000:7',
    nextHop: '2001:db8::1',
    customAttr: 'c06301ff'
});
assert.ok(values(older).includes('65000 → 65001'));
assert.ok(values(older).includes('65000:7'));
assert.deepEqual(items(older.find(group => group.title === 'MP Next Hop（BSID）')), ['2001:db8::1']);
assert.equal(older.find(group => group.raw).raw, 'c06301ff');

const segmentList = ['2001:db8::b', '2001:db8::a'];
const sr = cards({
    pathAttributes: [
        {
            type: 'srv6L2',
            value: '2001:db8::2',
            srv6EndpointBehavior: 24,
            srv6SidStructure: { locatorBlockLength: 48, transpositionLength: 0 }
        },
        { type: 'srPolicy', value: { preference: 0, weight: 1, bindingSid: '2001:db8::1', segments: segmentList } }
    ],
    mpNextHop: ''
});
assert.ok(values(sr).includes('2001:db8::2 · End.DT2M (24)'));
assert.deepEqual(items(sr[1]), ['0', '2001:db8::1', '1', segmentList]);
assert.ok(sr[1].items.some(item => item.label === 'Segment List（SRv6 SID）'));
const [mpls] = cards({ addressFamily: 19, segments: [16002, 0, 16001], bindingSid: 16 });
assert.deepEqual(
    mpls.items.map(({ label, value }) => [label, value]),
    [
        ['Binding SID（MPLS Label）', '16'],
        ['Segment List（MPLS Label）', ['16002', '0', '16001']]
    ]
);
assert.ok(items(sr[2])[0].includes('自动'));
const evpn = { addressFamily: 3, rd: '65000:1', ethernetTagId: 0, esi: '00:00:00:00:00:00:00:00:00:09', pathId: 0 };
const attached = cards({ ...evpn, routeType: 2, encapsulationType: 'vxlan', vni: 0, vni2: 42, pathAttributes: [] });
assert.deepEqual(items(attached.find(group => group.key === 'route-data')), ['0', '42', evpn.esi, 'VXLAN']);
assert.deepEqual(items(attached.find(group => group.key === 'route-encoding')), ['0']);
const noEsi = cards({ ...evpn, routeType: 1, label: 0, pathAttributes: [] });
assert.deepEqual(items(noEsi.find(group => group.key === 'route-data')), ['0']);
console.log('BGP route detail attributes preserve configured order, custom decoded bytes and legacy fields');
