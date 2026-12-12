const assert = require('node:assert/strict');
const path = require('node:path');
const Module = require('node:module');
const esbuild = require('esbuild');
const { collectBgpGeneratedRoutes } = require('../../electron/utils/bgp/simulator/bgpRouteGenerator');
const { describeBgpLsTlv } = require('../../electron/utils/bgp/bgpLsAttribute');

function renderer(file) {
    const root = process.env.NETNEXUS_SOURCE_PROJECT_ROOT || path.join(__dirname, '..', '..');
    const source = path.join(root, 'src', file);
    const result = esbuild.buildSync({
        entryPoints: [source],
        bundle: true,
        format: 'cjs',
        platform: 'node',
        write: false
    });
    const loaded = new Module(source, module);
    loaded._compile(result.outputFiles[0].text, source);
    return loaded.exports;
}

const {
    createRouteGroup,
    restoreRouteWorkspace,
    serializeRouteWorkspace,
    compileRouteTreePayload,
    getRouteEditorSections,
    getRouteNlriPreview,
    describeRouteRange,
    getGeneratedRouteColumns,
    validateRouteConfig,
    findRouteGroupOverlap
} = renderer('view/bgp/bgpRouteWorkspace.js');
const { normalizeLinkStateChange, formatLinkStateSummary } = renderer('view/bgp/bgpLinkStateSchema.js');
const { getBgpRouteAttributeCards } = renderer('utils/bgp/routeDetail.js');
const { isAttributeRuleRequired, isRouteRuleVisible } = renderer('view/bgp/bgpAttributeRules.js');
const make = (config, vpn = false) => createRouteGroup(vpn ? 'link-state-vpn' : 'link-state', 'LS', config);
const overlap = (left, right) => findRouteGroupOverlap([left, right], left.id);
const keys = config => getRouteEditorSections(config)[0].fields.map(field => field.key);
function generate(config) {
    assert.deepEqual(validateRouteConfig(config), {});
    const payload = compileRouteTreePayload(config);
    const rows = collectBgpGeneratedRoutes(payload);
    const preview = getRouteNlriPreview(config);
    assert.equal(preview.range, describeRouteRange(config));
    const record = rows[rows.length - 1];
    record.bgpLs = record.bgpLs.map(tlv => describeBgpLsTlv(tlv.type, Buffer.from(tlv.value, 'hex')));
    const items = getBgpRouteAttributeCards(record).find(group => group.title === 'BGP-LS Attribute (29)').items;
    return { payload, preview, record, items };
}

for (const vpn of [false, true]) {
    for (const [routeType, attribute, expectedNlri] of [
        [1, 'nodeName', 'Node · 1.1.1.1'],
        [2, 'igpMetric', 'Link · 1.1.1.1 → 2.2.2.2 · 1->2'],
        [3, 'prefixMetric', 'IPv4 Prefix · 10.0.0.0/24'],
        [4, 'prefixMetric', 'IPv6 Prefix · 2001:db8::/64']
    ]) {
        const profile = vpn ? 'link-state-vpn' : 'link-state';
        const group = make({ routeType, count: '8', nodeName: 'router-a', vpn: !vpn }, vpn);
        const { config } = group;
        const saved = serializeRouteWorkspace(profile, [group], group.id);
        assert.deepEqual(restoreRouteWorkspace(profile, saved).groups[0], group);
        assert.deepEqual(validateRouteConfig(config), {});
        assert.equal(keys(config).includes('rd'), vpn);
        assert.deepEqual(
            getRouteEditorSections(config)[1].childFields.map(field => field.key),
            [attribute]
        );
        const payload = compileRouteTreePayload(config, group);
        assert.equal(payload.vpn, vpn);
        assert.equal(payload.addressFamily, vpn ? 15 : 14);
        assert.equal(payload.nlriEncoding, 'mpReach');
        assert.equal(payload.nlriRules[0].type, 'mpNextHop');
        assert.ok(isAttributeRuleRequired(payload.nlriRules[0], payload));
        assert.equal(payload.rd, vpn ? '65000:1' : undefined);
        assert.equal('prefix' in payload, routeType >= 3);
        assert.equal('nodeName' in payload, routeType === 1);
        assert.equal('remoteRouterId' in payload, routeType === 2);
        assert.equal('ospfRouteType' in payload, routeType >= 3);
        const preview = getRouteNlriPreview(config);
        assert.equal(preview.count, 8);
        assert.equal(preview.rows.length, 6);
        assert.equal(preview.range, describeRouteRange(config));
        const rows = collectBgpGeneratedRoutes(payload);
        assert.equal(rows.length, 8);
        const record = rows[0];
        record.bgpLs = record.bgpLs.map(tlv => describeBgpLsTlv(tlv.type, Buffer.from(tlv.value, 'hex')));
        const columns = getGeneratedRouteColumns({ addressFamily: payload.addressFamily }, [], rows, rows.length);
        const nlri = columns.find(column => column.key === 'nlri').customRender({ record });
        assert.ok(nlri.startsWith(`${vpn ? 'bgp-ls-vpn' : 'bgp-ls'}:${expectedNlri}`), nlri);
        assert.equal(
            columns.some(column => column.key === 'rd'),
            vpn
        );
        const detail = getBgpRouteAttributeCards(record);
        const ls = detail.find(group => group.title === 'BGP-LS Attribute (29)');
        assert.equal(ls.items[0].value, routeType === 1 ? 'router-a' : '10');
        assert.equal(
            detail.some(group => group.key === 'route-rd'),
            vpn
        );
    }
}

const node = make({ count: 10 });
assert.equal(getRouteNlriPreview(node.config).rows[5].routerId, '1.1.1.6');
assert.ok(overlap(node, make({ routerId: '1.1.1.10', nodeName: 'other' })));
assert.equal(overlap(node, make({ routerId: '1.1.1.11' })), null);
assert.equal(overlap(node, make({ identifier: '9' })), null);
assert.equal(overlap(make({}, true), make({ rd: '65000:2' }, true)), null);
const link = normalizeLinkStateChange(node.config, { ...node.config, routeType: 2, protocolId: 2, linkMode: 'ipv6' });
assert.deepEqual(validateRouteConfig(link), {});
assert.equal(link.routerId, '0000.0000.0001');
assert.ok(!keys(link).includes('areaId'));
assert.ok(!keys(link).includes('localLinkId'));
assert.equal(getRouteNlriPreview(link).rows[1].interfaceAddress, '2001:db8::3');
const prefix = normalizeLinkStateChange(link, { ...link, routeType: 4, protocolId: 6, ospfRouteType: 3 });
assert.ok(!keys(prefix).includes('areaId'));
assert.equal(prefix.prefix, '2001:db8::');
assert.equal(getRouteNlriPreview(prefix).rows[1].prefix, '2001:db8:0:1::');
assert.equal(
    overlap(make(prefix), make({ ...prefix, count: '1', prefix: '2001:db8:0:1::1' })).nlri,
    'IPv6 Prefix · 2001:db8:0:1::/64'
);

const sid = normalizeLinkStateChange(node.config, {
    ...node.config,
    routeType: 6,
    mtId: '0',
    sidStructure: '32/16/16/0'
});
assert.equal(sid.protocolId, 6);
assert.ok(!keys(sid).includes('prefix'));
const protocols = config =>
    getRouteEditorSections(config)[0]
        .fields.find(field => field.key === 'protocolId')
        .options.map(item => item.value);
assert.deepEqual(protocols(sid), [1, 2, 4, 5, 6, 7]);
const peer = normalizeLinkStateChange(sid, { ...sid, protocolId: 7 });
assert.equal(peer.endpointBehavior, 5);
assert.ok(!keys(peer).includes('bgpLsId'));
assert.equal(normalizeLinkStateChange(peer, { ...peer, routeType: 1 }).protocolId, 3);
const policy = normalizeLinkStateChange(sid, { ...sid, routeType: 5 });
assert.deepEqual(protocols(policy), [9]);
assert.equal(policy.protocolId, 9);
assert.ok(!isRouteRuleVisible({ type: 'srPolicy' }, policy));
assert.ok(isRouteRuleVisible({ type: 'srPolicy' }, sid));
const changePolicy = {
    routeType: 5,
    count: '2',
    policyName: 'policy-1',
    candidateName: 'path-1',
    segments: '16001,16002'
};
for (const vpn of [false, true]) {
    const group = make(changePolicy, vpn);
    const { payload, preview, record, items } = generate(group.config);
    assert.ok(!('bgpLsId' in payload));
    assert.ok(!('lsSid' in payload));
    assert.equal(preview.rows[1].discriminator, 2);
    assert.equal(preview.rows[1].protocolId, 'Segment Routing');
    assert.match(formatLinkStateSummary(record), /SR Policy Candidate Path .*Color 100 .*Discriminator 2/);
    assert.ok(items.some(item => item.value === 'policy-1'));
    assert.ok(items.some(item => item.value.includes('16001 → 16002')));
    assert.ok(overlap(group, make({ ...changePolicy, discriminator: 2, preference: 10 }, vpn)));
    assert.equal(overlap(group, make({ ...changePolicy, color: '200' }, vpn)), null);

    const sidGroup = make({ ...peer, count: '2' }, vpn);
    const epe = generate(sidGroup.config);
    assert.equal(epe.preview.rows[1].endpointBehavior, 'End.X');
    assert.equal(epe.preview.rows[1].lsSid, '2001:db8:1::2');
    assert.equal(epe.record.mtId, 0);
    assert.match(formatLinkStateSummary(epe.record), /SRv6 SID · 2001:db8:1::2 · MT-ID 0/);
    assert.ok(epe.items.some(item => item.value.includes('End.X (5)')));
    assert.ok(epe.items.some(item => item.value.includes('Peer AS=65001')));
    assert.ok(epe.items.some(item => item.value.includes('LB=32')));
    assert.ok(overlap(sidGroup, make({ ...peer, lsSid: '2001:db8:1::2', endpointBehavior: 6 }, vpn)));
    assert.equal(overlap(sidGroup, make({ ...peer, mtId: 1 }, vpn)), null);
    const profile = vpn ? 'link-state-vpn' : 'link-state';
    const saved = serializeRouteWorkspace(profile, [group, sidGroup], sidGroup.id);
    assert.deepEqual(restoreRouteWorkspace(profile, saved).groups, [group, sidGroup]);
}
const capabilities = generate(make({ protocolId: 2, msd: '41:8,45:4', capabilityFlags: '0' }).config);
assert.ok(capabilities.items.some(item => item.label.includes('Node MSD') && item.value.length === 2));
assert.ok(capabilities.items.some(item => item.label.includes('SRv6 Capabilities')));
const endX = generate({ ...link, count: '2', endXSid: '2001:db8::10', endXMode: 'lan', sidStructure: '32/16/16/0' });
assert.equal(endX.preview.rows[1].endXSid, '2001:db8::11');
assert.ok(endX.items.some(item => item.label.includes('LAN End.X') && item.value.includes('LB=32')));
const locator = generate({ ...prefix, count: '1', locatorMetric: '0', algorithm: '128' });
assert.ok(locator.items.some(item => item.label.includes('SRv6 Locator') && item.value.includes('Algorithm=128')));
for (const [field, input] of [
    ['nodeName', { nodeName: 'x'.repeat(256) }],
    ['routerId', { protocolId: 1, routerId: '1.2.3.4' }],
    ['identifier', { identifier: '18446744073709551616' }],
    ['igpMetric', { routeType: 2, igpMetric: '65536' }],
    ['count', { routeType: 4, mask: '0', count: '2' }],
    ['rd', { rd: 'bad' }],
    ['segments', { routeType: 5, segments: '16000,2001:db8::1' }],
    ['bindingSid', { routeType: 5, segments: '16000', bindingSid: '2001:db8::1' }],
    ['count', { routeType: 5, discriminator: '4294967295', count: '2' }],
    ['protocolId', { routeType: 6, protocolId: 3 }],
    ['lsSid', { routeType: 6, lsSid: '192.0.2.1' }],
    ['mtId', { routeType: 6, mtId: '4096' }],
    ['sidStructure', { routeType: 6, sidStructure: '64/64/1/0' }],
    ['peerFlags', { routeType: 6, protocolId: 7, peerFlags: '1' }],
    ['msd', { routeType: 2, protocolId: 6, msd: '41:2,41:3' }]
]) {
    const { config } = make(input, true);
    assert.ok(validateRouteConfig(config)[field], field);
    assert.equal(getRouteNlriPreview(config).error.field, field);
}
console.log('BGP Link-State workspace, saved routes, previews, overlap and detail tests passed');
