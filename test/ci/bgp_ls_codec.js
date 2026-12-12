const assert = require('node:assert/strict');
const shared = require('../../shared/bgpLs');
const { parseBgpLsNlri } = require('../../electron/utils/bgp/addressFamily/bgpLs');
const {
    encodeBgpLsNlri,
    makeBgpLsRouteKey,
    normalizeBgpLsRoute,
    iterateBgpLsRouteInputs
} = require('../../electron/utils/bgp/simulator/bgpLs');

const node = {
    routeType: 1,
    protocolId: 3,
    identifier: '18446744073709551615',
    asn: '65000',
    bgpLsId: '0',
    areaId: '0.0.0.0',
    routerId: '1.1.1.1',
    nodeName: 'edge'
};
const link = { ...node, routeType: 2, remoteRouterId: '2.2.2.2', localLinkId: 1, remoteLinkId: 2, igpMetric: 10 };
const ipv4 = { ...node, routeType: 3, prefix: '192.0.2.253', mask: 25, prefixMetric: 0 };
const ipv6 = { ...ipv4, routeType: 4, protocolId: 6, prefix: '2001:db8::abcd', mask: 65 };
const isis = { ...node, protocolId: 1, routerId: '0000.0000.ffff', asn: '', bgpLsId: '' };
const numbered = {
    ...link,
    linkMode: 'ipv4',
    interfaceAddress: '192.0.2.1',
    neighborAddress: '192.0.2.2'
};

// Fixed bytes verify length, order, Instance-ID precision and descriptor encoding independently of our parser.
assert.equal(
    encodeBgpLsNlri(node).toString('hex'),
    '0001002d03ffffffffffffffff01000020020000040000fde8020100040000000002020004000000000203000401010101'
);
assert.equal(
    encodeBgpLsNlri({ ...isis, vpn: true, rd: '65536:7' }).toString('hex'),
    '0001001f000200010000000701ffffffffffffffff0100000a0203000600000000ffff'
);
assert.equal(normalizeBgpLsRoute(isis).descriptors[0].children.length, 1);
assert.deepEqual(normalizeBgpLsRoute(node).bgpLs, [{ type: 1026, value: '65646765' }]);
assert.deepEqual(normalizeBgpLsRoute(link).bgpLs, [{ type: 1095, value: '000a' }]);
assert.deepEqual(normalizeBgpLsRoute(ipv4).bgpLs, [{ type: 1155, value: '00000000' }]);
assert.deepEqual(normalizeBgpLsRoute({ ...ipv6, prefixMetric: 0xffffffff }).bgpLs, [{ type: 1155, value: 'ffffffff' }]);
assert.equal(normalizeBgpLsRoute({ ...ipv4, prefixMetric: '' }).bgpLs, undefined);
const wide = { ...link, ...isis, routeType: 2, remoteRouterId: '00:00:00:00:00:02', igpMetric: 0x123456 };
assert.deepEqual(normalizeBgpLsRoute(wide).bgpLs, [{ type: 1095, value: '123456' }]);
assert.equal(encodeBgpLsNlri(ipv4).subarray(-14).toString('hex'), '01080001010109000519c0000280');
assert.equal(encodeBgpLsNlri(ipv6).subarray(-14).toString('hex'), '0109000a4120010db80000000000');
assert.equal(
    encodeBgpLsNlri({ ...ipv4, mask: 0 })
        .subarray(-5)
        .toString('hex'),
    '0109000100'
);
assert.deepEqual(
    normalizeBgpLsRoute({ ...ipv4, ospfRouteType: 3 }).descriptors[0].children.map(tlv => tlv.type),
    [512, 513, 515]
);
const explicit = Array.from(
    iterateBgpLsRouteInputs({
        vpn: true,
        rd: '65000:10',
        routes: [
            { ...isis, protocolId: 2 },
            { ...numbered, protocolId: 4 },
            { ...ipv6, protocolId: 5 }
        ]
    })
);
assert.deepEqual(
    explicit.map(row => row.protocol),
    ['IS-IS L2', 'Direct', 'Static']
);
assert.ok(explicit.every(row => row.rd === '65000:10'));
assert.deepEqual(
    explicit[2].descriptors.map(tlv => tlv.type),
    [256, 265]
);

// RFC 9514. The SRv6 SID is an NLRI descriptor, distinct from the Prefix-SID attribute.
const sid = { ...isis, routeType: 6, lsSid: '2001:db8::1', mtId: '4095', sidStructure: '32/16/16/0' };
const epe = {
    ...node,
    routeType: 6,
    protocolId: 7,
    lsSid: '2001:db8::1',
    peerAs: 65536,
    peerBgpId: '192.0.2.9',
    peerFlags: 160,
    weight: 7
};
const sidHex = '20010db8000000000000000000000001';
assert.equal(
    encodeBgpLsNlri(sid).toString('hex'),
    '0006003101ffffffffffffffff0100000a0203000600000000ffff010700020fff02060010' + sidHex
);
assert.equal(
    encodeBgpLsNlri(epe).toString('hex'),
    '0006003107ffffffffffffffff01000010020000040000fde8020400040101010102060010' + sidHex
);
const sidRows = Array.from(iterateBgpLsRouteInputs({ ...sid, count: 2 }));
assert.deepEqual(
    sidRows.map(row => row.lsSid),
    ['2001:db8::1', '2001:db8::2']
);
assert.equal(sidRows[0].mtId, 4095);
assert.equal(sidRows[0].prefixSid, undefined);
assert.deepEqual(sidRows[0].bgpLs, [
    { type: 1250, value: '00010000' },
    { type: 1252, value: '20101000' }
]);
assert.deepEqual(normalizeBgpLsRoute(epe).bgpLs, [
    { type: 1250, value: '00050000' },
    { type: 1251, value: 'a007000000010000c0000209' }
]);
assert.equal(normalizeBgpLsRoute({ ...epe, mtId: '0' }).mtId, 0);
assert.notEqual(makeBgpLsRouteKey(epe), makeBgpLsRouteKey({ ...epe, mtId: 0 }));
assert.equal(makeBgpLsRouteKey(epe), makeBgpLsRouteKey({ ...epe, peerAs: 65537, weight: 12, bgpLsId: 77 }));
const altered = { ...sid, endpointBehavior: 2, algorithm: 128, sidStructure: '' };
assert.deepEqual(normalizeBgpLsRoute(altered).bgpLs, [{ type: 1250, value: '00020080' }]);
assert.equal(makeBgpLsRouteKey(sid), makeBgpLsRouteKey(altered));
const sidRange = shared.getBgpLsRange(sid);
assert.equal(sidRange.signature, shared.getBgpLsRange(altered).signature);
assert.equal(sidRange.format(sidRange.start), 'SRv6 SID · 2001:db8::1');
for (const protocolId of [4, 5, 6]) {
    const route = normalizeBgpLsRoute({ ...node, routeType: 6, protocolId, lsSid: '2001:db8::1' });
    assert.deepEqual(
        route.descriptors.map(tlv => tlv.type),
        [256, 518]
    );
    assert.equal(
        route.descriptors[0].children.some(tlv => tlv.type === 514),
        protocolId === 6
    );
}

const msd = '41:8, 42:4,44:6,45:4';
const capable = { ...isis, capabilityFlags: '16384', msd };
assert.deepEqual(normalizeBgpLsRoute(capable).bgpLs, [
    { type: 266, value: '29082a042c062d04' },
    { type: 1026, value: '65646765' },
    { type: 1038, value: '40000000' }
]);
assert.equal(makeBgpLsRouteKey(capable), makeBgpLsRouteKey(isis));
const adjacency = {
    ...wide,
    endXSid: sid.lsSid,
    sidFlags: 128,
    algorithm: 3,
    weight: 2,
    sidStructure: sid.sidStructure,
    msd
};
const lan = { ...adjacency, endXMode: 'lan' };
const ospfLan = { ...lan, protocolId: 6, routerId: node.routerId, remoteRouterId: link.remoteRouterId, igpMetric: '' };
const structure = '04e4000420101000';
assert.deepEqual(normalizeBgpLsRoute(adjacency).bgpLs, [
    { type: 267, value: '29082a042c062d04' },
    { type: 1095, value: '123456' },
    { type: 1106, value: '000580030200' + sidHex + structure }
]);
assert.deepEqual(normalizeBgpLsRoute(lan).bgpLs.at(-1), {
    type: 1107,
    value: '000580030200000000000002' + sidHex + structure
});
assert.deepEqual(normalizeBgpLsRoute(ospfLan).bgpLs.at(-1), {
    type: 1108,
    value: '00058003020002020202' + sidHex + structure
});
assert.equal(
    Array.from(iterateBgpLsRouteInputs({ ...adjacency, count: 2 }))[1].bgpLs.at(-1).value,
    '00058003020020010db8000000000000000000000002' + structure
);
assert.equal(makeBgpLsRouteKey(lan), makeBgpLsRouteKey(wide));
assert.equal(shared.getBgpLsRange(adjacency).signature, shared.getBgpLsRange(wide).signature);
assert.deepEqual(shared.getBgpLsRange(adjacency).start, shared.getBgpLsRange(wide).start);
const locator = { ...ipv6, locatorMetric: 65537, locatorFlags: 128, algorithm: 5 };
assert.deepEqual(normalizeBgpLsRoute(locator).bgpLs, [
    { type: 1155, value: '00000000' },
    { type: 1162, value: '8005000000010001' }
]);
assert.equal(makeBgpLsRouteKey(locator), makeBgpLsRouteKey(ipv6));
assert.deepEqual(
    normalizeBgpLsRoute({ ...ipv4, locatorMetric: 5, endXSid: 'bad', nodeName: 'bad', msd: 'bad' }),
    normalizeBgpLsRoute(ipv4)
);

for (const config of [
    node,
    isis,
    link,
    wide,
    numbered,
    ipv4,
    ipv6,
    sid,
    epe,
    capable,
    adjacency,
    lan,
    ospfLan,
    locator
]) {
    for (const rd of [null, '65000:1', '192.0.2.1:42', '70000:65535']) {
        const input = { ...config, vpn: !!rd, rd, count: '3' };
        const rows = Array.from(iterateBgpLsRouteInputs(input));
        assert.equal(rows.length, 3);
        assert.equal(new Set(rows.map(makeBgpLsRouteKey)).size, 3);
        for (const [index, row] of rows.entries()) {
            const preview = shared.getBgpLsRouteAt(input, index);
            assert.deepEqual(shared.normalizeBgpLsRoute(preview), preview);
            const bytes = encodeBgpLsNlri(preview);
            assert.equal(bytes.readUInt16BE(2), bytes.length - 4);
            const { route, position } = parseBgpLsNlri(bytes, 0, !!rd);
            assert.equal(position, bytes.length);
            assert.equal(route.valid, true);
            assert.equal(route.rd, rd);
            assert.deepEqual(encodeBgpLsNlri(row), bytes);
            assert.deepEqual(normalizeBgpLsRoute(row), row);
            assert.equal(makeBgpLsRouteKey(route), makeBgpLsRouteKey(row));
        }
    }
}

assert.equal(shared.getBgpLsRouteAt({ ...isis, count: 2 }, 1).routerId, '0000.0001.0000');
assert.equal(shared.getBgpLsRouteAt({ ...ipv4, count: 2 }, 1).ip, '192.0.3.0');
assert.equal(shared.getBgpLsRouteAt({ ...ipv6, count: 2 }, 1).ip, '2001:db8:0:0:8000::');
const descriptor = config => Array.from(iterateBgpLsRouteInputs({ ...config, count: 2 }))[1].descriptors.slice(2);
assert.equal(descriptor(link)[0].value, '3->4');
assert.deepEqual(
    descriptor(numbered).map(tlv => [tlv.type, tlv.value]),
    [
        [259, '192.0.2.3'],
        [260, '192.0.2.4']
    ]
);
const v6link = { ...link, linkMode: 'ipv6', interfaceAddress: '2001:db8::1', neighborAddress: '2001:db8::2' };
assert.deepEqual(
    descriptor(v6link).map(tlv => [tlv.type, tlv.value]),
    [
        [261, '2001:db8::3'],
        [262, '2001:db8::4']
    ]
);
const range = shared.getBgpLsRange({ ...link, count: 3 });
assert.equal(range.format(range.start), 'Link · 1→2');
assert.deepEqual(range.step, [2n, 2n]);
assert.equal(
    range.signature,
    shared.getBgpLsRange({ ...link, igpMetric: 99, localLinkId: 3, remoteLinkId: 4 }).signature
);
assert.notEqual(range.signature, shared.getBgpLsRange({ ...link, remoteRouterId: '1.1.1.2' }).signature);
assert.equal(
    makeBgpLsRouteKey(node),
    makeBgpLsRouteKey({ ...node, identifier: '0xffffffffffffffff', nodeName: 'other' })
);
assert.equal(makeBgpLsRouteKey(ipv4), makeBgpLsRouteKey({ ...ipv4, prefix: '192.0.2.128', prefixMetric: 77 }));
assert.notEqual(makeBgpLsRouteKey(node), makeBgpLsRouteKey({ ...node, identifier: '18446744073709551614' }));
assert.notEqual(
    makeBgpLsRouteKey({ ...link, vpn: true, rd: '1:1' }),
    makeBgpLsRouteKey({ ...link, vpn: true, rd: '1:2' })
);
assert.notEqual(makeBgpLsRouteKey(isis), makeBgpLsRouteKey({ ...isis, bgpLsId: '0' }));
const opaque = { routeType: 500, rawNlri: 'C0ffee' };
assert.equal(encodeBgpLsNlri(opaque).toString('hex'), '01f40003c0ffee');
assert.equal(makeBgpLsRouteKey(opaque), makeBgpLsRouteKey(normalizeBgpLsRoute(opaque)));
assert.notEqual(makeBgpLsRouteKey(opaque), makeBgpLsRouteKey({ ...opaque, routeType: 501 }));

for (const [base, field, value] of [
    [node, 'routeType', 7],
    [node, 'protocolId', 0],
    [node, 'identifier', '18446744073709551616'],
    [node, 'identifier', 2 ** 53],
    [node, 'identifier', '0xZZ'],
    [node, 'asn', '-1'],
    [node, 'bgpLsId', 0x100000000],
    [node, 'areaId', '256.0.0.1'],
    [node, 'nodeName', '路由器'],
    [node, 'nodeName', 'a'.repeat(256)],
    [node, 'pathId', 1],
    [node, 'count', 0],
    [isis, 'routerId', '192.0.2.1'],
    [link, 'remoteRouterId', '::1'],
    [link, 'igpMetric', 65536],
    [wide, 'igpMetric', 0x1000000],
    [link, 'localLinkId', -1],
    [numbered, 'interfaceAddress', '169.254.0.1'],
    [v6link, 'neighborAddress', 'fe80::2'],
    [{ ...numbered, count: 33000 }, 'interfaceAddress', '169.253.255.255'],
    [ipv4, 'mask', 33],
    [ipv4, 'ospfRouteType', 7],
    [ipv6, 'prefixMetric', 0x100000000],
    [ipv6, 'prefix', '192.0.2.1'],
    [sid, 'protocolId', 3],
    [node, 'protocolId', 7],
    [sid, 'lsSid', '10.0.0.1'],
    [sid, 'lsSid', '::'],
    [sid, 'lsSid', 'ff02::1'],
    [{ ...sid, lsSid: 'feff:ffff:ffff:ffff:ffff:ffff:ffff:ffff' }, 'count', 2],
    [sid, 'mtId', 4096],
    [sid, 'endpointBehavior', 65536],
    [sid, 'algorithm', 256],
    [sid, 'sidFlags', -1],
    [sid, 'sidStructure', '32/16/16/65'],
    [sid, 'sidStructure', '32/16/16'],
    [epe, 'asn', ''],
    [epe, 'routerId', '0.0.0.0'],
    [epe, 'peerAs', 0],
    [epe, 'endpointBehavior', 1],
    [epe, 'peerBgpId', 'not-an-ip'],
    [epe, 'peerFlags', 1],
    [epe, 'sidFlags', 32],
    [epe, 'weight', 256],
    [capable, 'msd', '41:1,41:2'],
    [capable, 'msd', '42:256'],
    [capable, 'msd', '42'],
    [capable, 'capabilityFlags', 65536],
    [adjacency, 'endXSid', 'not-an-ip'],
    [adjacency, 'endXSid', 'ff00::1'],
    [adjacency, 'endXBehavior', 18],
    [adjacency, 'endXBehavior', -1],
    [adjacency, 'endXMode', 'illegal'],
    [{ ...ospfLan, protocolId: 4 }, 'endXMode', 'lan'],
    [locator, 'locatorMetric', -1],
    [locator, 'locatorFlags', 256],
    [{ ...sid, lsSid: 'ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff' }, 'count', 2],
    [{ ...adjacency, endXSid: 'ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff' }, 'count', 2],
    [{ ...node, vpn: true }, 'rd', '70000:65536'],
    [{ ...node, routerId: '255.255.255.255' }, 'count', 2],
    [{ ...isis, routerId: 'ffff.ffff.ffff' }, 'count', 2],
    [{ ...link, remoteLinkId: 0xfffffffe }, 'count', 2],
    [{ ...ipv6, mask: 0 }, 'count', 2]
]) {
    const config = { ...base, [field]: value };
    assert.throws(() => shared.validateBgpLsConfig(config), { field });
    assert.throws(() => iterateBgpLsRouteInputs(config).next(), { field });
}
assert.throws(() => encodeBgpLsNlri({ ...opaque, rawNlri: '00xx' }), /NLRI/);
assert.throws(() => encodeBgpLsNlri({ ...opaque, vpn: true }), /NLRI/);
assert.throws(() => normalizeBgpLsRoute({ routeType: 1, rawNlri: '00' }), /truncated/);
console.log('BGP-LS and BGP-LS VPN codec, generation and validation passed');
