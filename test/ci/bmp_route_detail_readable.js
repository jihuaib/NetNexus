const assert = require('node:assert/strict');
const path = require('node:path');
const Module = require('node:module');
const { buildSync } = require('esbuild');
const BmpSession = require('../../electron/worker/bmp/bmpSession');
const { parsePathAttributes } = require('../../electron/utils/bgp/bgpPacketParser');
const { parseBgpLsNlri } = require('../../electron/utils/bgp/addressFamily/bgpLs');
const { parseFlowSpecNlri } = require('../../electron/utils/bgp/addressFamily/flowSpec');
const { builders } = require('../../scripts/mockBmpClient');
const { pathAttribute, richAttributes, evpnRoute, bgpLsRoute, flowSpecRoute } = require('../fixtures/bmpRouteDetail');

const filename = path.resolve(__dirname, '../../src/utils/bmp/routeDetail.js');
const helper = new Module(filename, module);
helper.filename = filename;
helper.paths = Module._nodeModulePaths(path.dirname(filename));
helper._compile(
    buildSync({
        entryPoints: [filename],
        bundle: true,
        write: false,
        platform: 'node',
        format: 'cjs',
        target: 'node16'
    }).outputFiles[0].text,
    filename
);
const {
    buildReadableRouteDetailModel,
    buildRouteDetailModel,
    formatReadableAsPath,
    formatReadableRouteIdentity,
    getRoutePrefixFields
} = helper.exports;
const text = groups =>
    groups
        .map(group =>
            [
                group.title,
                group.description,
                ...group.items.flatMap(item => [item.label, item.value]),
                ...(group.tags || [])
            ]
                .flat()
                .join('\n')
        )
        .join('\n');

const route = { afi: 1, safi: 1, ip: '203.0.113.0', mask: 24, ...richAttributes() };
const original = JSON.stringify(route);
const model = buildReadableRouteDetailModel(route);
const attributes = text(model.attributes);
for (const value of [
    'IGP（本 AS 内部起源）',
    '65000 → 65101',
    '65010',
    '192.0.2.10',
    'NO_EXPORT',
    'NO_ADVERTISE',
    'NO_EXPORT_SUBCONFED',
    '65000:100',
    '65000:200:300',
    '65000:400',
    '65000:500',
    '192.0.2.9',
    '192.0.2.11',
    '192.0.2.12'
])
    assert.ok(attributes.includes(value), `missing readable attribute ${value}`);
assert.ok(!attributes.includes('[object Object]'));
assert.ok(!attributes.includes('rawValueHex'));
assert.ok(!attributes.includes('pathAttributes['));
const unknown = model.attributes.find(group => group.raw === 'deadbeef');
assert.ok(unknown, 'unknown attribute retains its uninterpreted raw value');
assert.ok(unknown.title.includes('99'));
assert.equal(unknown.items.length, 0);
assert.ok(!attributes.includes('展开原始'));
assert.ok(!attributes.includes('原始编码'));
assert.ok(buildRouteDetailModel(route).attributes.some(item => item.value === 'deadbeef'));
assert.equal(JSON.stringify(route), original, 'presentation must not mutate the complete original route');

for (const [value, expected] of [
    [0, 'IGP（本 AS 内部起源）'],
    [1, 'EGP（通过 EGP 协议学习）'],
    [2, 'INCOMPLETE（其他方式学习）']
]) {
    const bytes = pathAttribute(1, Buffer.from([value]));
    const update = parsePathAttributes(bytes, 0, bytes.length, {});
    const origin = BmpSession.prototype.extractRouteAttributes.call({}, update);
    assert.ok(text(buildReadableRouteDetailModel(origin).attributes).includes(expected));
}
for (const value of [
    '不向本 AS 或本 AS 联邦之外发布',
    '不向任何 BGP 邻居发布',
    '包括同一联邦中的其他成员 AS',
    '普通数值的具体含义由运营者定义',
    '本地值由管理员定义',
    '用于 VPN 路由导入和导出策略',
    '帮助避免 VPN 站点之间的路由环路'
]) {
    assert.ok(attributes.includes(value), `missing attribute meaning: ${value}`);
}

const communities = Array.from({ length: 45 }, (_, index) => 65000 * 65536 + 500 + index);
const communityModel = buildReadableRouteDetailModel(richAttributes(1, communities));
const communityTags = communityModel.attributes.find(group => group.tags?.includes('65000:500')).tags;
assert.deepEqual(
    communityTags,
    communities.map((_, index) => `65000:${500 + index}`)
);

const legacy = buildReadableRouteDetailModel({
    origin: 'IGP',
    asPath: '65000 65100',
    nextHop: '::ffff:c0a8:e401',
    communities: '65000:1 NO_EXPORT RT 65000:400 SOO 65000:500',
    extendedCommunities: ['RT 65001:600'],
    largeCommunities: '65000:2:3 65536:4:5'
});
for (const value of [
    '65000 → 65100',
    '::ffff:192.168.228.1',
    '65000:1',
    'NO_EXPORT',
    '65000:400',
    '65000:500',
    '65001:600',
    '65000:2:3',
    '65536:4:5'
]) {
    assert.ok(text(legacy.attributes).includes(value), `legacy scalar attribute lost ${value}`);
}
const legacyStandard = legacy.attributes.find(group => group.title === '标准 Community');
assert.equal(legacyStandard.tags.length, 2, 'legacy mixed RT/SOO values must be classified as extended communities');
const communityPolicies = {
    pathAttributes: [
        {
            typeCode: 8,
            communities: ['65535:0', '65535:666', '65535:6', '65535:7', 'no-export', '65000:123']
        },
        {
            typeCode: 16,
            extCommunities: [
                { rawHex: '030b000000000064', formatted: 'unknown(3|11)' },
                { rawHex: '060000000000002a', formatted: 'unknown(6|0)' },
                { rawHex: '0601000000000060', formatted: 'unknown(6|1)' },
                // Historical parsers mislabeled these subtype collisions as RT/SOO.
                { rawHex: '0602aabbccddeeff', formatted: 'RT 2864434397:61183' },
                { rawHex: '0603aabbccddeeff', formatted: 'SOO 2864434397:61183' },
                { rawHex: '9902000100000002', formatted: 'RT 65536:2' },
                { rawHex: '8006fde8447a0000', formatted: 'unknown(128|6)' },
                { rawHex: '800cfde842c80000', formatted: 'unknown(128|12)' },
                'hex:800900000000002e',
                'hex:8108c00002010064',
                'hex:030b400100000064',
                'hex:030c000000000008',
                'hex:430c000000000008'
            ]
        }
    ]
};
const policiesBefore = JSON.stringify(communityPolicies);
const policyDetails = buildReadableRouteDetailModel(communityPolicies);
const policyText = text(policyDetails.attributes);
for (const value of [
    'GRACEFUL_SHUTDOWN',
    'BLACKHOLE',
    'LLGR_STALE',
    'NO_LLGR',
    'NO_EXPORT',
    '65535:666',
    '65000:123',
    '颜色值',
    '100',
    '标记位（Flags）',
    'Color-Only 类型（CO）',
    'Color 100 (Flags=0x4001, CO=1)',
    '速率上限（字节/秒）',
    '速率上限（报文/秒）',
    'Traffic Marking DSCP 46',
    'Redirect RT 192.0.2.1:100',
    'MAC 迁移序号',
    '42',
    'MPLS 标签',
    'aa:bb:cc:dd:ee:ff',
    'VXLAN',
    '兼容性提示',
    'Non-standard'
]) {
    assert.ok(policyText.includes(value), `community meaning or field is missing: ${value}`);
}
assert.ok(!policyText.includes('2864434397:61183'), 'stored EVPN values must override stale RT/SOO interpretation');
assert.ok(!policyText.includes('65536:2'), 'unknown type must not inherit an unrelated RT subtype interpretation');
assert.ok(policyDetails.attributes.some(group => group.title.includes('ES-Import RT')));
assert.ok(policyDetails.attributes.some(group => group.title === '路由器 MAC'));
assert.ok(policyDetails.attributes.some(group => group.title === 'FlowSpec 重定向'));
assert.ok(policyDetails.attributes.some(group => group.raw === '9902000100000002'));
assert.equal(
    JSON.stringify(communityPolicies),
    policiesBefore,
    'historical community decoding must not mutate snapshots'
);
for (const rawHex of ['40040000bf800000', '000400007fc00000', '000400007f800000']) {
    const invalidBandwidth = { pathAttributes: [{ typeCode: 16, extCommunities: [{ rawHex }] }] };
    const before = JSON.stringify(invalidBandwidth);
    const detail = buildReadableRouteDetailModel(invalidBandwidth).attributes[0];
    assert.equal(detail.raw, rawHex, 'invalid IEEE bandwidth encoding remains available as original bytes');
    assert.ok(detail.items.some(item => item.label === '解析状态' && item.value === '无效'));
    assert.ok(detail.items.some(item => item.label === '解析说明' && item.value.length));
    assert.equal(detail.tags.length, 0, 'invalid bandwidth must not appear as an ordinary parsed value');
    assert.ok(!detail.items.some(item => item.label.startsWith('带宽（')));
    assert.equal(JSON.stringify(invalidBandwidth), before, 'invalid bandwidth decoding must not mutate raw snapshots');
}
const legacyPathBytes = Buffer.concat([
    pathAttribute(2, Buffer.concat([Buffer.from([2, 2]), builders.u16(65000), builders.u16(23456)])),
    pathAttribute(17, Buffer.concat([Buffer.from([2, 1]), builders.u32(70000)]), 0xc0)
]);
const legacyUpdate = parsePathAttributes(legacyPathBytes, 0, legacyPathBytes.length, { asnSize: 2 });
assert.deepEqual(legacyUpdate.errors, []);
const reconstructed = BmpSession.prototype.extractRouteAttributes.call({}, { ...legacyUpdate, asnSize: 2 });
assert.equal(reconstructed.wireAsPath, '65000 23456');
assert.equal(reconstructed.asPath, '65000 70000');
const effectivePath = buildReadableRouteDetailModel(reconstructed).attributes.find(group => group.title === 'AS 路径');
assert.equal(effectivePath.items.find(item => item.label === '有效路径').value, '65000 → 70000');
assert.equal(effectivePath.items.find(item => item.label === '报文中的两字节路径').value, '65000 → 23456');

const segments = [
    { type: 2, values: [65000, 65100], expected: '65000 → 65100' },
    { type: 1, values: [65200, 65300], expected: '{65200, 65300}' },
    { type: 3, values: [65400, 65500], expected: '(65400 → 65500)' },
    { type: 4, values: [65600, 65700], expected: '[65600, 65700]' }
];
const segmentBytes = Buffer.concat(
    segments.map(segment =>
        Buffer.concat([
            Buffer.from([segment.type, segment.values.length]),
            ...segment.values.map(value => builders.u32(value))
        ])
    )
);
const pathBytes = pathAttribute(2, segmentBytes);
const parsed = parsePathAttributes(pathBytes, 0, pathBytes.length, { asnSize: 4 });
assert.deepEqual(parsed.errors, []);
const pathModel = buildReadableRouteDetailModel(BmpSession.prototype.extractRouteAttributes.call({}, parsed));
for (const segment of segments) assert.ok(text(pathModel.attributes).includes(segment.expected));

for (const [typeCode, rawValueHex] of [
    [9, 'c00002'],
    [10, 'c000020bc0'],
    [32, '0000fde8000000c8000001']
]) {
    const invalid = buildReadableRouteDetailModel({
        pathAttributes: [{ typeCode, rawValueHex, length: rawValueHex.length / 2 }]
    });
    const raw = invalid.attributes.find(group => group.raw === rawValueHex);
    assert.ok(raw, `malformed attribute ${typeCode} remains available as raw bytes`);
    assert.equal(raw.items.length, 0, `malformed attribute ${typeCode} must not manufacture decoded values`);
    assert.equal((raw.tags || []).length, 0);
}

const nlriCases = [
    [evpnRoute(), ['MAC/IP Advertisement', 'aa:bb:cc:dd:ee:01', '192.0.2.11']],
    [
        bgpLsRoute(),
        ['OSPFv2', '本地节点', '远端节点', '65009', '10.100.0.1', '65109', '10.200.0.1', '10.10.0.1', '10.10.0.2']
    ],
    [flowSpecRoute(), ['203.0.113.0/24', 'TCP', '443']]
];
assert.deepEqual(formatReadableRouteIdentity(evpnRoute()), {
    title: 'EVPN MAC/IP 路由',
    summary: 'aa:bb:cc:dd:ee:01 · 192.0.2.11'
});
assert.deepEqual(formatReadableRouteIdentity(bgpLsRoute()), {
    title: 'BGP-LS 链路路由',
    summary: 'OSPFv2 · 10.100.0.1 → 10.200.0.1'
});
for (const [record, expected] of nlriCases) {
    const before = JSON.stringify(record);
    const nlri = text(buildReadableRouteDetailModel({ client: { sysName: 'semantic-router' }, route: record }).nlri);
    for (const value of expected) assert.ok(nlri.includes(value), `missing readable NLRI ${value}`);
    assert.ok(!nlri.includes('[object Object]'));
    assert.ok(!nlri.includes('raw:'));
    if (record.afi === 25) {
        assert.ok(nlri.includes('evpn:mac-ip:tag=100:mac='));
        assert.ok(!nlri.includes(record.rd));
    }
    if (record.afi === 16388) assert.ok(nlri.includes(record.ip));
    assert.equal(JSON.stringify(record), before);
}

// The same fields move between sections by route type. A zero-valued field is present.
const esi = '00:01:02:03:04:05:06:07:08:09';
const macModel = buildReadableRouteDetailModel(evpnRoute());
const rawMac = buildRouteDetailModel(evpnRoute());
for (const field of ['nlriDetail.rd', 'nlriDetail.esi', 'nlriDetail.labels[0].raw24']) {
    assert.ok(rawMac.attributes.some(item => item.field === field));
    assert.ok(!rawMac.nlri.some(item => item.field === field));
}
for (const property of [esi, 'VNI 10000', 'VXLAN']) {
    assert.ok(text(macModel.attributes).includes(property));
    assert.ok(!text(macModel.nlri).includes(property));
}
const evpn = { addressFamily: 3, rd: '65000:1', ethernetTagId: 0, esi, pathId: 0 };
const prefixValues = route => getRoutePrefixFields(route).map(field => field.value);
const reporters = [{ routerId: '192.0.2.1', asn: 65001, reason: 9, timestamp: '18446744073709551615' }];
for (const afi of [1, 2]) {
    const received = { afi, safi: 81, nlriDetail: { reporters } };
    assert.deepEqual(prefixValues(received), [
        '192.0.2.1 · AS 65001\n9 · Local Link Down\nUnix 秒 18446744073709551615'
    ]);
    const repeated = { ...received, pathId: 0, nlriDetail: { reporters: [...reporters, ...reporters] } };
    assert.deepEqual(
        getRoutePrefixFields(repeated).map(({ label }) => label),
        ['Reporter 1', 'Reporter 2']
    );
    assert.ok(!text(buildReadableRouteDetailModel(repeated).attributes).includes('Path ID'));
    const speaker = { routerId: '192.0.2.1', asn: 65001 };
    assert.deepEqual(prefixValues({ afi, safi: 81, reporters: [speaker, { ...speaker, reason: 0 }] }), [
        '192.0.2.1 · AS 65001\n未携带原因码',
        '192.0.2.1 · AS 65001\n0 · Unspecified'
    ]);
}
assert.ok(prefixValues({ ...evpn, routeType: 1 }).includes(esi));
assert.ok(prefixValues({ ...evpn, routeType: 4 }).includes(esi));
const type5 = { ...evpn, routeType: 5, gatewayIp: '192.0.2.91', ip: '10.0.0.0', mask: 24, label: 0 };
assert.deepEqual(prefixValues(type5), ['Type 5', 0, '10.0.0.0/24']);
const type5Model = buildReadableRouteDetailModel(type5);
for (const property of [esi, type5.gatewayIp, 'MPLS Label', 'Path ID']) {
    assert.ok(!text(type5Model.nlri).includes(property));
    assert.ok(text(type5Model.attributes).includes(property));
}
const imet = buildReadableRouteDetailModel({
    afi: 25,
    safi: 70,
    nlriDetail: {
        routeType: 3,
        ethernetTagId: 0,
        originatingRouterIp: '192.0.2.1',
        pmsiTunnel: { tunnelType: 6, tunnelTypeName: 'Ingress Replication', label: { label: 43 } },
        srv6Services: [{ serviceType: 'l2', sidInfos: [{ sid: '2001:db8::43' }] }]
    }
});
for (const property of ['Ingress Replication', 'MPLS 43', '2001:db8::43']) {
    assert.ok(!text(imet.nlri).includes(property));
    assert.ok(text(imet.attributes).includes(property));
}
const synch = buildReadableRouteDetailModel({
    afi: 25,
    safi: 70,
    nlriDetail: { routeType: 8, esi, ethernetTagId: 0, flags: 0, maximumResponseTime: 42, reserved: 0 }
});
for (const property of ['Flags', '最大响应时间', '保留字段']) {
    assert.ok(!text(synch.nlri).includes(property));
    assert.ok(text(synch.attributes).includes(property));
}
const labelled = buildReadableRouteDetailModel({
    afi: 2,
    safi: 128,
    ip: '2001:db8::',
    mask: 48,
    rd: '65000:5',
    nlriDetail: { labels: [{ label: 0 }], pathId: 0 }
});
assert.ok(!text(labelled.nlri).includes('65000:5'));
assert.ok(text(labelled.attributes).includes('65000:5'));
assert.ok(!text(labelled.nlri).includes('MPLS 0'));
assert.ok(!text(labelled.nlri).includes('Path ID'));
assert.ok(text(labelled.attributes).includes('MPLS 0'));
assert.ok(labelled.attributes.some(group => group.items.some(item => item.label === 'Path ID' && item.value === '0')));
const policy = buildReadableRouteDetailModel({
    afi: 2,
    safi: 73,
    nlriDetail: { distinguisher: 0, color: 4, endpoint: '2001:db8::1' },
    pathAttributes: [
        {
            typeCode: 23,
            tunnelEncapsulation: {
                tlvs: [
                    {
                        tunnelType: 15,
                        tunnelTypeName: 'SR Policy',
                        subTlvs: [
                            { name: 'Preference', value: 100 },
                            {
                                name: 'Segment List',
                                subTlvs: [
                                    { name: 'Weight', value: 0 },
                                    { name: 'Segment Type B', value: '2001:db8::46' }
                                ]
                            }
                        ]
                    }
                ]
            }
        }
    ]
});
assert.ok(text(policy.nlri).includes('Distinguisher'));
assert.ok(!text(policy.nlri).includes('2001:db8::46'));
for (const property of ['Preference', 'Weight', 'Segment Type B', '2001:db8::46'])
    assert.ok(text(policy.attributes).includes(property));
const ipv4Policy = { afi: 1, safi: 73, nlriDetail: { distinguisher: 0, color: 4, endpoint: '192.0.2.1' } };
assert.deepEqual(prefixValues(ipv4Policy), [0, 4, '192.0.2.1']);
assert.ok(buildReadableRouteDetailModel(ipv4Policy).nlri.some(card => card.title === 'IPv4 SR Policy'));
const mvpn = {
    addressFamily: 6,
    rd: '65000:33',
    routeType: 2,
    sourceAs: 65001,
    groupIp: '239.1.1.1',
    originatingRouterIp: '198.51.100.1'
};
assert.deepEqual(prefixValues(mvpn), ['Type 2', mvpn.sourceAs]);
assert.deepEqual(prefixValues({ ...mvpn, routeType: 4, leafRouteKey: '0102' }), [
    'Type 4',
    '0102',
    mvpn.originatingRouterIp
]);

const leaf = buildReadableRouteDetailModel({
    afi: 1,
    safi: 5,
    rd: '0:0',
    nlriDetail: { routeType: 4, rawNlri: '020c0000fde8000000210000fde9c6336401' }
});
for (const key of ['AS 65001', '198.51.100.1']) assert.ok(text(leaf.nlri).includes(key));
assert.ok(!text(leaf.nlri).includes('65000:33'));
assert.ok(!text(leaf.nlri).includes('0000fde8'));
assert.ok(text(leaf.attributes).includes('65000:33'));

// Parser fallback strings must not turn undecoded payloads into apparent semantic values.
const flowNlri = parseFlowSpecNlri(Buffer.from('0563deadbeef', 'hex'), 0, 1).route;
assert.equal(flowNlri.valid, false);
const opaqueFlow = { afi: 1, safi: 133, ip: flowNlri.prefix, nlriDetail: flowNlri };
const flowModel = buildReadableRouteDetailModel(opaqueFlow);
assert.ok(!text(flowModel.nlri).includes('deadbeef'));
assert.ok(!formatReadableRouteIdentity(opaqueFlow).summary.includes('deadbeef'));
assert.ok(text(flowModel.nlri).includes('类型 99'));
assert.ok(text(flowModel.overviewGroups).includes('Unknown FlowSpec component type: 99'));
assert.equal(flowModel.nlri[0].raw, flowNlri.rawNlri);

const lsTlv = (type, value) => Buffer.concat([builders.u16(type), builders.u16(value.length), value]);
const lsBody = Buffer.concat([
    Buffer.from([1]),
    builders.u32(0),
    builders.u32(0),
    lsTlv(
        256,
        Buffer.concat([
            lsTlv(512, builders.u32(65000)),
            lsTlv(515, Buffer.from('010203040506', 'hex')),
            lsTlv(900, Buffer.from('deadbeef', 'hex'))
        ])
    ),
    lsTlv(512, Buffer.from('000001', 'hex'))
]);
const lsNlri = parseBgpLsNlri(Buffer.concat([builders.u16(1), builders.u16(lsBody.length), lsBody]), 0).route;
const opaqueLs = { afi: 16388, safi: 71, nlriDetail: lsNlri };
const lsModel = buildReadableRouteDetailModel(opaqueLs);
assert.ok(text(lsModel.nlri).includes('65000'));
assert.ok(text(lsModel.nlri).includes('010203040506'), 'valid hexadecimal IGP identifiers remain readable');
assert.ok(text(lsModel.nlri).includes('类型 900'));
assert.ok(!text(lsModel.nlri).includes('deadbeef'));
assert.ok(!text(lsModel.nlri).includes('000001'));
assert.ok(!formatReadableRouteIdentity(opaqueLs).summary.includes('deadbeef'));

const sidHex = '20010db8000000000000000000000001';
const partialSid = {
    pathAttributes: [
        {
            typeCode: 40,
            rawValueHex: 'deadbeef',
            prefixSid: {
                formatted: `SRv6 L3 ${sidHex}`,
                errors: ['SID address was not decoded'],
                srv6Services: [
                    {
                        serviceType: 'l3',
                        sidInfos: [{ sidHex, endpointBehaviorName: 'End.DT6', sidStructure: { functionLength: 0 } }]
                    }
                ]
            }
        }
    ]
};
const sidModel = buildReadableRouteDetailModel(partialSid);
assert.ok(!text(sidModel.attributes).includes(sidHex));
assert.ok(text(sidModel.attributes).includes('End.DT6'));
assert.ok(sidModel.attributes[0].items.some(item => item.value === '0'));
assert.ok(text(sidModel.overviewGroups).includes('SID address was not decoded'));
const decodedSid = JSON.parse(JSON.stringify(partialSid));
decodedSid.pathAttributes[0].prefixSid.srv6Services[0].sidInfos[0].sid = '2001:db8::1';
assert.ok(text(buildReadableRouteDetailModel(decodedSid).attributes).includes('2001:db8::1'));

const tlvRoute = {
    routeTlvs: [
        { type: 99, rawValueHex: 'deadbeef', value: { type: 'Buffer', data: [222, 173, 190, 239] } },
        { type: 3, name: 'VRF/Table Name', value: 'deadbeef-vrf' },
        { type: 4, decoded: { flags: 0, status: 0, knownFlag: false, error: 'Path status is truncated' } }
    ],
    source: { sysName: 'router', payload: { type: 'Buffer', data: [222, 173, 190, 239] } }
};
const tlvModel = buildReadableRouteDetailModel(tlvRoute);
assert.equal(tlvModel.tlvs[0].items.length, 0, 'opaque Buffer values must not be displayed as parsed TLV content');
assert.ok(tlvModel.tlvs[0].title.includes('99'));
assert.ok(text(tlvModel.tlvs).includes('deadbeef-vrf'), 'decoded text remains even when it resembles a hex value');
assert.ok(tlvModel.tlvs[2].items.some(item => item.label === '扩展 Flags' && item.value === '0'));
assert.ok(tlvModel.tlvs[2].items.some(item => item.value === '否'));
assert.ok(text(tlvModel.overviewGroups).includes('Path status is truncated'));
assert.ok(!text(tlvModel.overviewGroups).includes('222'));

for (const partial of [
    null,
    { communities: [null, undefined, { value: 0 }, '65000:1'], largeCommunities: [null, '65000:2:3'] },
    {
        pathAttributes: [
            null,
            undefined,
            [],
            15,
            { typeCode: 8, communities: [null, {}, { value: 0 }, '65000:1'], rawValueHex: '00000000fde80001' },
            { typeCode: 16, extCommunities: [null, {}, 'RT 65000:400'], rawValueHex: '0002fde800000190' },
            { typeCode: 32, largeCommunities: [null, '65000:2:3'], rawValueHex: '0000fde80000000200000003' }
        ]
    }
]) {
    const before = JSON.stringify(partial);
    assert.doesNotThrow(() => buildReadableRouteDetailModel(partial));
    assert.equal(JSON.stringify(partial), before, 'partial route preservation');
}
for (const asPath of ['', []]) {
    assert.equal(formatReadableAsPath(asPath), '空 AS 路径');
}

console.log('BMP readable route detail regression passed');
