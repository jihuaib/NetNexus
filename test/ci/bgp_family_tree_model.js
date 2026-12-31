const assert = require('node:assert/strict');
const path = require('node:path');
const Module = require('node:module');
const esbuild = require('esbuild');
const ipaddr = require('ipaddr.js');
const sourcePath = path.resolve(__dirname, '../../src/view/bgp/bgpRouteWorkspace.js');
const bundled = esbuild.buildSync({
    entryPoints: [sourcePath],
    bundle: true,
    format: 'cjs',
    platform: 'node',
    write: false
});
const loaded = new Module(sourcePath, module);
loaded._compile(bundled.outputFiles[0].text, sourcePath);
const {
    ROUTE_PROFILES,
    getRouteProfile,
    createRouteGroup,
    restoreRouteWorkspace,
    serializeRouteWorkspace,
    compileRouteTreePayload,
    validateRouteConfig,
    findRouteGroupOverlap,
    describeRouteRange,
    getRouteResultColumns,
    getGeneratedRouteColumns,
    getRouteSections,
    getRouteEditorSections,
    getSrPolicyTree,
    getRouteNlriPreview,
    getRouteEditorConfig,
    normalizeQpRouteIpChange
} = loaded.exports;
const {
    buildAttributeRuleContext,
    getGeneratedAttributeValues
} = require('../../electron/utils/bgp/simulator/bgpAttributeRules');
const { collectBgpGeneratedRoutes } = require('../../electron/utils/bgp/simulator/bgpRouteGenerator');

for (const profile of Object.values(ROUTE_PROFILES)) {
    const nativePolicy = profile.key.endsWith('-sr-policy');
    const sid = { id: 'sid', type: 'srv6', mode: 'fixed', value: '2001:db8::10' };
    const tunnel = {
        id: 'tunnel',
        type: 'srPolicy',
        mode: 'fixed',
        value: { segmentType: 'mpls', segments: [16001, 16002], weight: '3' }
    };
    const group = createRouteGroup(profile, '属性', {
        count: '1',
        attributeRules: nativePolicy ? [sid] : [sid, tunnel]
    });
    const saved = serializeRouteWorkspace(profile, [group], group.id);
    const { config } = restoreRouteWorkspace(profile, saved).groups[0];
    assert.deepEqual(validateRouteConfig(config), {}, profile.key);
    const payload = compileRouteTreePayload(config);
    assert.deepEqual(payload.attributeRules, group.config.attributeRules, profile.key);
    const [record] = collectBgpGeneratedRoutes({ ...payload, routerId: '192.168.56.1', localAs: 65535 });
    assert.equal(record.srv6Sid, sid.value, profile.key);
    assert.equal(record.pathAttributes.filter(attr => attr.type === 'srPolicy').length, 1);
    const columns = getGeneratedRouteColumns(config, [], [record], 1);
    assert.equal(columns.find(column => column.key === 'srv6Sid').customRender({ record }), sid.value);
    const tunnelColumn = columns.find(column => column.key === 'srPolicy');
    if (nativePolicy) {
        assert.equal(tunnelColumn, undefined);
        assert.deepEqual(record.segments, config.segments);
    } else {
        assert.equal(tunnelColumn.customRender({ record }), '16001 → 16002');
        assert.equal(record.weight, 3);
    }
}

const ipv4Profile = getRouteProfile('ipv4');
const labelProfile = getRouteProfile('ipv4-label');
const storedColumns = getGeneratedRouteColumns(
    { addressFamily: 1 },
    [
        { addressFamily: 1, routeCount: 25, resultColumns: { rules: ['addPath', 'med', 'origin', 'med'] } },
        { addressFamily: 1, routeCount: 25, resultColumns: { rules: ['med', 'originatorId'] } },
        { addressFamily: 2, routeCount: 1, resultColumns: { rules: ['localPref'] } }
    ],
    [],
    50
);
assert.deepEqual(
    storedColumns.map(column => column.key),
    ['nlri', 'pathId', 'med:0', 'origin', 'med:1', 'originatorId']
);
const storedMeds = {
    pathAttributes: [
        { type: 'med', value: 0 },
        { type: 'med', value: 41 }
    ]
};
assert.deepEqual(
    storedColumns
        .filter(column => column.dataIndex === 'med')
        .map(column => column.customRender({ record: storedMeds })),
    [0, 41]
);
const legacyColumns = getGeneratedRouteColumns(
    { addressFamily: 12 },
    [],
    [{ addressFamily: 12, label: 60, pathId: 5, ...storedMeds }],
    1
);
assert.deepEqual(
    legacyColumns.map(column => column.key),
    ['nlri', 'pathId', 'label', 'med:0', 'med:1']
);
const mvpnColumns = getGeneratedRouteColumns(
    { addressFamily: 6, routeType: 4 },
    [
        { addressFamily: 6, routeCount: 1, resultColumns: { routeType: 4, rules: ['origin'] } },
        { addressFamily: 6, routeCount: 1, resultColumns: { routeType: 1, rules: ['med'] } }
    ],
    [],
    1
);
assert.deepEqual(
    mvpnColumns.map(column => column.key),
    ['nlri', 'leafRouteKey', 'originatingRouterIp', 'origin']
);
for (const profile of ['ipv4', 'ipv4-label', 'ipv6', 'ipv4-qp', 'ipv6-qp', 'vpnv4', 'vpnv6']) {
    const config = createRouteGroup(profile).config;
    const sections = getRouteEditorSections(config);
    const [nlri] = sections;
    assert.deepEqual(
        sections.map(section => section.id),
        ['nlri', 'attributes']
    );
    assert.deepEqual(
        nlri.fields.map(field => field.key),
        [...(profile === 'ipv4' ? ['nlriEncoding'] : []), 'prefix', 'mask', 'count']
    );
}
const rangeQpConfig = createRouteGroup('ipv6-qp', 'range', { ipGenerationMode: 'rangeIncrement' }).config;
assert.ok(getRouteEditorSections(rangeQpConfig)[0].fields.some(field => field.key === 'ipRangeStartBit'));
for (const routeType of [1, 2, 3, 4, 5, 6, 7]) {
    const [nlri, , generation] = getRouteEditorSections(createRouteGroup('ipv4-mvpn', 'mvpn', { routeType }).config);
    assert.ok(nlri.fields.some(field => field.key === 'count'));
    assert.equal(generation, undefined);
    assert.equal(
        nlri.fields.some(field => field.key === 'rd'),
        routeType !== 4
    );
    assert.deepEqual(nlri.childFields, []);
}
assert.deepEqual(ipv4Profile.addressFamilies, [1]);
assert.deepEqual(labelProfile.addressFamilies, [12]);
assert.equal(ipv4Profile.title, 'IPv4-UNC');
assert.equal(labelProfile.title, 'IPv4 Label');
const classic = createRouteGroup('ipv4', 'classic', {
    addressFamily: 12,
    prefix: '10.0.0.1',
    mask: '24',
    count: '2',
    rd: '65000:7',
    nlriRules: [
        { id: 'paths', type: 'addPath', count: 2, enabled: true },
        { id: 'hidden-mp', type: 'mpNextHop', mode: 'fixed', value: 'invalid' },
        { id: 'hidden-label', type: 'label', mode: 'fixed', value: 'invalid' }
    ],
    attributeRules: []
});
assert.equal(classic.config.addressFamily, 1, 'each IPv4 page fixes its address family');
assert.deepEqual(validateRouteConfig(classic.config), {}, 'classic NLRI ignores inactive MP and label drafts');
const classicPayload = compileRouteTreePayload(classic.config, classic);
assert.equal(classicPayload.nlriEncoding, 'auto', 'classic NLRI must retain automatic encoding');
assert.equal(classicPayload.rd, '65000:7', 'the shared page preserves the legacy RD payload');
assert.equal(classicPayload.groupId, classic.id);
assert.deepEqual(
    classicPayload.nlriRules.map(({ type, id, cycle }) => [type, id, cycle]),
    [['addPath', 'paths', 2]]
);
assert.equal(classicPayload.nlriPatterns.prefix.repeat, 2);
assert.deepEqual(
    [0, 1].map(i => getGeneratedAttributeValues(buildAttributeRuleContext(classicPayload), i).pathId),
    [0, 1]
);
const explicitMp = { ...classic.config, nlriEncoding: 'mpReach' };
assert.ok(validateRouteConfig(explicitMp)['rule:hidden-mp']);
assert.ok(compileRouteTreePayload(explicitMp).nlriRules.some(rule => rule.id === 'hidden-mp'));
const label = createRouteGroup('ipv4-label', 'label', { ...classic.config, nlriPatterns: {}, nlriRules: undefined });
assert.equal(label.config.addressFamily, 12);
assert.deepEqual(validateRouteConfig(label.config), {});
assert.deepEqual(
    label.config.nlriRules.map(rule => rule.type),
    ['mpNextHop', 'label']
);
const defaultLabel = createRouteGroup('ipv4-label');
assert.equal(
    defaultLabel.config.attributeRules.some(rule => rule.type === 'nextHop'),
    false
);
assert.equal(
    createRouteGroup('ipv4').config.attributeRules.some(rule => rule.type === 'nextHop'),
    true
);
const labelPayload = compileRouteTreePayload(defaultLabel.config);
const labelAttributes = getGeneratedAttributeValues(buildAttributeRuleContext(labelPayload), 0);
assert.equal(labelAttributes.mpNextHop, '');
assert.equal(
    labelAttributes.attr.pathAttributes.some(entry => entry.type === 'nextHop'),
    false
);
assert.ok(getRouteResultColumns(defaultLabel.config).some(column => column.key === 'label'));
assert.ok(getRouteResultColumns(defaultLabel.config).some(column => column.key === 'mpNextHop'));
assert.equal(
    getRouteResultColumns(classic.config).some(column => column.key === 'label'),
    false
);
for (const [profile, group] of [
    ['ipv4', classic],
    ['ipv4-label', defaultLabel]
]) {
    const sections = getRouteSections(group.config, profile);
    assert.equal(sections[0].title, '前缀范围');
    const fields = sections.flatMap(section => section.fields);
    assert.equal(
        fields.some(field => field.key === 'addressFamily'),
        false
    );
    assert.equal(fields.find(field => field.key === 'prefix').testId, `bgp-${profile}-route-prefix-input`);
}
const mixedWorkspace = {
    ...label.config,
    routeWorkspace: { version: 6, groups: [classic, label], activeGroupId: label.id }
};
for (const [profile, expected] of [
    ['ipv4', classic],
    ['ipv4-label', label]
]) {
    const restored = restoreRouteWorkspace(profile, mixedWorkspace);
    assert.equal(restored.activeGroupId, expected.id);
    assert.equal(restored.groups.length, 1);
    assert.equal(restored.groups[0].id, expected.id);
    assert.equal(restored.groups[0].name, expected.name);
    assert.deepEqual(restored.groups[0].config, expected.config);
    const saved = serializeRouteWorkspace(profile, [classic, label], label.id);
    assert.equal(saved.routeWorkspace.version, 6, 'both IPv4 pages retain the legacy workspace format');
    assert.equal(saved.routeWorkspace.groups.length, 1);
    assert.equal(saved.routeWorkspace.activeGroupId, expected.id);
    assert.equal(saved.addressFamily, expected.config.addressFamily);
    assert.deepEqual(restoreRouteWorkspace(profile, saved).groups, restored.groups);
}
const opaqueRdWorkspace = {
    ...mixedWorkspace,
    routeWorkspace: {
        ...mixedWorkspace.routeWorkspace,
        groups: [classic, label].map(group => ({ ...group, config: { ...group.config, rd: 'tenantA' } }))
    }
};
for (const profile of ['ipv4', 'ipv4-label']) {
    const restored = restoreRouteWorkspace(profile, opaqueRdWorkspace);
    const group = restored.groups[0];
    assert.equal(group.config.rd, 'tenantA');
    assert.deepEqual(validateRouteConfig(group.config), {}, 'legacy IPv4 RD is an opaque route key');
    assert.equal(compileRouteTreePayload(group.config, group).rd, 'tenantA');
    assert.equal(serializeRouteWorkspace(profile, restored.groups, restored.activeGroupId).routeWorkspace.version, 6);
    assert.match(
        validateRouteConfig({ ...group.config, prefix: '255.255.255.255', mask: 32, count: 3 }).count,
        /超出/,
        'opaque RD must not bypass prefix-range overflow validation'
    );
}
const emptyLabel = createRouteGroup('ipv4-label', 'empty', { nlriRules: [], attributeRules: [] });
const restoredEmptyLabel = restoreRouteWorkspace(
    'ipv4-label',
    serializeRouteWorkspace('ipv4-label', [emptyLabel], emptyLabel.id)
).groups[0];
assert.deepEqual(restoredEmptyLabel.config.nlriRules, []);
assert.deepEqual(restoredEmptyLabel.config.attributeRules, []);
assert.equal(restoreRouteWorkspace('ipv4-label', null).groups[0].config.addressFamily, 12);
assert.equal(findRouteGroupOverlap([classic, label], classic.id), null, 'UNC and Label occupy separate NLRI keys');
const sameLabel = createRouteGroup('ipv4-label', 'other label', {
    ...label.config,
    nlriRules: [{ id: 'different-label', type: 'label', mode: 'fixed', value: 999 }]
});
assert.ok(findRouteGroupOverlap([label, sameLabel], label.id), 'labels do not change IPv4 NLRI identity');
assert.equal(describeRouteRange(label.config), '10.0.0.0/24 → 10.0.1.0/24');
for (const profile of ['ipv4', 'ipv4-label']) {
    const config = createRouteGroup(profile, 'validation', { nlriRules: [], attributeRules: [] }).config;
    assert.ok(validateRouteConfig({ ...config, prefix: '10.1' }).prefix);
    assert.ok(validateRouteConfig({ ...config, count: '1e2' }).count);
    assert.ok(validateRouteConfig({ ...config, mask: ' 24' }).mask);
    assert.ok(validateRouteConfig({ ...config, ipStep: '1e0' }).ipStep);
    assert.deepEqual(validateRouteConfig({ ...config, prefix: '0.0.0.0', mask: 0, count: 1 }), {});
}

for (const name of ['ipv6', 'ipv4-qp', 'ipv6-qp', 'ipv4-mvpn', 'ipv6-mvpn', 'ipv4-sr-policy', 'ipv6-sr-policy']) {
    const profile = getRouteProfile(name);
    const group = createRouteGroup(profile);
    assert.deepEqual(validateRouteConfig(group.config), {}, `${name} defaults must be generatable`);
    const payload = compileRouteTreePayload(group.config, group);
    assert.equal(payload.groupId, group.id);
    assert.equal(payload.addressFamily, profile.addressFamily);
    assert.ok([...payload.attributeRules, ...payload.nlriRules].every(rule => !Object.hasOwn(rule, 'enabled')));
    const compiled = buildAttributeRuleContext(payload);
    assert.equal(compiled.enabled, true);
    const attributes = getGeneratedAttributeValues(compiled, 0);
    assert.ok(!attributes.attr.pathAttributes.some(entry => entry.type === 'nextHop'));
    assert.equal(attributes.mpNextHop, '');
    assert.ok(getRouteResultColumns(group.config).length >= 2);
    const empty = createRouteGroup(name, 'empty', { ...group.config, nlriRules: [], attributeRules: [] });
    const saved = serializeRouteWorkspace(profile, [empty], empty.id);
    const restored = restoreRouteWorkspace(profile, saved);
    assert.equal(restored.activeGroupId, empty.id);
    assert.deepEqual(restored.groups[0].config.nlriRules, []);
    assert.deepEqual(restored.groups[0].config.attributeRules, []);
    assert.notEqual(createRouteGroup(profile).id, empty.id);
    assert.deepEqual(
        getGeneratedAttributeValues(buildAttributeRuleContext(compileRouteTreePayload(empty.config)), 0).attr
            .pathAttributes,
        []
    );
}
const srPolicy = createRouteGroup('ipv6-sr-policy', 'candidate paths', {
    endpoint: '2001:db8::0001',
    segments: ['2001:db8:1::2', '2001:db8:1::1'],
    count: '3'
});
const srPayload = compileRouteTreePayload(srPolicy.config, srPolicy);
assert.equal(srPayload.addressFamily, 18);
assert.equal(srPayload.endpoint, '2001:db8::1');
assert.deepEqual(srPayload.segments, ['2001:db8:1::2', '2001:db8:1::1']);
const srTree = getSrPolicyTree(srPolicy, 'bgp-ipv6-sr-policy');
const [tunnel] = srTree.attributes;
assert.equal(srTree.attributes.length, 1);
assert.equal(tunnel.policyKey, 'tunnel');
assert.equal(tunnel.editor, 'srPolicyTunnel');
assert.ok(!tunnel.children?.length);
const srNlriSection = getRouteEditorSections(srPolicy.config).find(section => section.id === 'nlri');
assert.equal(srNlriSection.editor, 'srPolicyNlri');
assert.deepEqual(
    srNlriSection.fields.map(field => field.key),
    ['count', 'distinguisher', 'color', 'endpoint']
);
assert.deepEqual(srNlriSection.childFields, []);
assert.ok(!getRouteEditorSections(srPolicy.config).some(section => section.id === 'generation'));
const ipv4Policy = createRouteGroup('ipv4-sr-policy', 'IPv4 endpoints', {
    count: 3,
    srPolicyPatterns: { distinguisher: { mode: 'fixed' }, endpoint: { mode: 'increment' } },
    segments: ['16000', 0],
    bindingSid: '2001:db8::a'
});
assert.deepEqual(validateRouteConfig(ipv4Policy.config), {});
const ipv4Payload = compileRouteTreePayload(ipv4Policy.config, ipv4Policy);
assert.equal(ipv4Payload.addressFamily, 19);
assert.equal(ipv4Payload.segmentType, 'mpls');
assert.deepEqual(ipv4Payload.segments, [16000, 0]);
assert.equal(ipv4Payload.bindingSid, '2001:db8::a');
assert.deepEqual(
    getRouteNlriPreview(ipv4Policy.config).rows.map(row => row.endpoint),
    ['192.0.2.1', '192.0.2.2', '192.0.2.3']
);
const ipv4Endpoint = getRouteEditorSections(ipv4Policy.config)[0].fields.find(field => field.key === 'endpoint');
assert.match(ipv4Endpoint.help, /0\.0\.0\.0/);
assert.equal(ipv4Endpoint.testId, 'bgp-ipv4-sr-policy-route-endpoint-input');
const ipv4Tail = createRouteGroup('ipv4-sr-policy', 'overlapping endpoint', { endpoint: '192.0.2.3' });
assert.match(findRouteGroupOverlap([ipv4Policy, ipv4Tail], ipv4Tail.id).nlri, /192\.0\.2\.3/);
assert.equal(findRouteGroupOverlap([ipv4Policy, srPolicy], ipv4Policy.id), null);
assert.ok(validateRouteConfig({ ...ipv4Policy.config, endpoint: '2001:db8::1' }).endpoint);
assert.ok(validateRouteConfig({ ...ipv4Policy.config, segments: [16000, '2001:db8::1'] })['segments.1']);
assert.ok(validateRouteConfig({ ...ipv4Policy.config, segments: ['2001:db8::1'] })['segments.0']);
const ipv4Srv6 = createRouteGroup('ipv4-sr-policy', 'SRv6 path', { segments: ['2001:db8::1'], bindingSid: '16' });
assert.equal(ipv4Srv6.config.segmentType, 'srv6');
assert.equal(compileRouteTreePayload(ipv4Srv6.config).bindingSid, 16);
const ipv4Saved = serializeRouteWorkspace('ipv4-sr-policy', [ipv4Policy, ipv4Srv6], ipv4Srv6.id);
assert.deepEqual(
    restoreRouteWorkspace('ipv4-sr-policy', ipv4Saved).groups.map(group => group.config),
    [ipv4Policy.config, ipv4Srv6.config]
);
const segmentColumn = getRouteResultColumns(ipv4Policy.config).find(column => column.key === 'segments');
assert.equal(segmentColumn.customRender({ record: ipv4Payload }), '16000 → 0');
const savedSr = serializeRouteWorkspace('ipv6-sr-policy', [srPolicy], srPolicy.id);
assert.deepEqual(restoreRouteWorkspace('ipv6-sr-policy', savedSr).groups[0].config, srPolicy.config);
assert.ok(srPayload.nlriRules.some(rule => rule.type === 'mpNextHop' && rule.mode === 'auto'));
for (const absent of ['bindingSid', 'weight', 'preference', 'prefix', 'mask']) assert.ok(!(absent in srPayload));
assert.ok(validateRouteConfig({ ...srPolicy.config, segments: ['2001:db8::1', '192.0.2.1'] })['segments.1']);
assert.ok(validateRouteConfig({ ...srPolicy.config, segments: [] }).segments);
assert.ok(validateRouteConfig({ ...srPolicy.config, distinguisher: '4294967295' }).count);
assert.ok(validateRouteConfig({ ...srPolicy.config, weight: '0' }).weight);
const srTail = createRouteGroup('ipv6-sr-policy', 'same endpoint', { endpoint: '2001:db8::1', distinguisher: 3 });
assert.ok(findRouteGroupOverlap([srPolicy, srTail], srTail.id));
for (const patch of [{ color: 101 }, { endpoint: '::' }, { distinguisher: 4 }]) {
    assert.equal(
        findRouteGroupOverlap([srPolicy, { ...srTail, config: { ...srTail.config, ...patch } }], srTail.id),
        null
    );
}
assert.match(describeRouteRange(srPolicy.config), /Distinguisher 1.*Distinguisher 3/);
const matrix = createRouteGroup('ipv6-sr-policy', 'two colors, three endpoints', {
    count: 6,
    srPolicyPatterns: {
        distinguisher: { mode: 'fixed' },
        color: { mode: 'increment', step: '100', repeat: 3 },
        endpoint: { mode: 'increment', cycle: 3 }
    }
});
assert.deepEqual(validateRouteConfig(matrix.config), {});
const expected = [100, 200].flatMap(color =>
    [1, 2, 3].map(i => ({ distinguisher: 1, color, endpoint: `2001:db8::${i}` }))
);
assert.deepEqual(getRouteNlriPreview(matrix.config).rows, expected);
assert.equal(getRouteNlriPreview(matrix.config).count, 6);
assert.deepEqual(getRouteNlriPreview({ ...matrix.config, count: 4 }).rows, expected.slice(0, 4));
assert.deepEqual(getRouteNlriPreview({ ...matrix.config, count: 12 }).rows, expected);
assert.deepEqual(compileRouteTreePayload(matrix.config, matrix).srPolicyPatterns, matrix.config.srPolicyPatterns);
const restoredMatrix = restoreRouteWorkspace(
    'ipv6-sr-policy',
    serializeRouteWorkspace('ipv6-sr-policy', [matrix], matrix.id)
);
assert.deepEqual(restoredMatrix.groups[0].config, matrix.config);
assert.match(describeRouteRange(matrix.config), /Color 100 · 2001:db8::1 → Distinguisher 1 · Color 200 · 2001:db8::3/);
const matchSr = (config, other) =>
    findRouteGroupOverlap(
        [
            { ...matrix, config },
            { ...srTail, config: other }
        ],
        matrix.id
    );
assert.match(matchSr(matrix.config, { ...srTail.config, ...expected[5] }).nlri, /Color 200 · 2001:db8::3/);
assert.equal(matchSr({ ...matrix.config, count: 4 }, { ...srTail.config, ...expected[5] }), null);
const badPattern = { ...matrix.config, srPolicyPatterns: { color: { mode: 'increment', repeat: 0 } } };
assert.ok(validateRouteConfig(badPattern)['srPolicyPatterns.color.repeat']);
assert.equal(getRouteNlriPreview(badPattern).error.field, 'srPolicyPatterns.color.repeat');
const repeated = {
    ...matrix.config,
    srPolicyPatterns: { ...matrix.config.srPolicyPatterns, color: { mode: 'fixed' } }
};
assert.ok(validateRouteConfig(repeated).count);
assert.deepEqual(getRouteNlriPreview(repeated).rows, []);
// A large matrix can share just its last NLRI, and odd and even endpoint ranges stay disjoint.
const largeMatrix = {
    ...matrix.config,
    count: 30000000,
    srPolicyPatterns: {
        ...matrix.config.srPolicyPatterns,
        color: { mode: 'increment', step: '1', repeat: 3 },
        endpoint: { mode: 'increment', step: '2', cycle: 3 }
    }
};
assert.ok(matchSr(largeMatrix, { ...srTail.config, distinguisher: 1, color: 10000099, endpoint: '2001:db8::5' }));
assert.equal(matchSr(largeMatrix, { ...largeMatrix, endpoint: '2001:db8::2' }), null);
const alternating = {
    ...srPolicy.config,
    count: 1000000000,
    srPolicyPatterns: { color: { mode: 'increment', cycle: 2 } }
};
assert.equal(matchSr(alternating, { ...alternating, color: 99 }), null);
assert.ok(matchSr(alternating, { ...alternating, distinguisher: 2, color: 101 }));
const srColumns = getRouteResultColumns(srPolicy.config);
assert.equal(
    srColumns.find(column => column.key === 'segments').customRender({ record: srPayload }),
    '2001:db8:1::2 → 2001:db8:1::1'
);
const ipv6 = createRouteGroup('ipv6', 'large', { prefix: '2001:db8::1', mask: 64, count: 100000000 });
const v6tail = createRouteGroup('ipv6', 'tail', { prefix: '2001:db8:0:1::abcd', mask: 64, count: 1 });
assert.ok(findRouteGroupOverlap([ipv6, v6tail], v6tail.id));
assert.equal(findRouteGroupOverlap([ipv6, { ...v6tail, config: { ...v6tail.config, mask: 65 } }], v6tail.id), null);
assert.match(describeRouteRange(ipv6.config), /2001:db8::\/64/);
assert.ok(validateRouteConfig({ ...ipv6.config, prefix: 'ffff:ffff:ffff:ffff::', count: 2 }).count);

const ipv6Default = createRouteGroup('ipv6');
assert.equal(ipv6Default.config.ipStep, '1');
assert.equal(compileRouteTreePayload(ipv6Default.config).ipStep, '1');
assert.ok(
    getRouteSections(ipv6Default.config, 'ipv6')
        .flatMap(section => section.fields)
        .some(field => field.key === 'ipStep')
);
const sparseIpv6 = createRouteGroup('ipv6', '子网步长', {
    prefix: '2001:db8::abcd',
    mask: 64,
    count: 3,
    ipStep: '2',
    nlriRules: [{ id: 'paths', type: 'addPath', mode: 'increment', start: 0, step: 1, cycle: 2 }]
});
assert.deepEqual(validateRouteConfig(sparseIpv6.config), {});
const sparseIpv6Payload = compileRouteTreePayload(sparseIpv6.config, sparseIpv6);
assert.equal(sparseIpv6Payload.ipStep, '2');
const sparsePathContext = buildAttributeRuleContext(sparseIpv6Payload);
assert.equal(sparseIpv6Payload.count, 3);
assert.deepEqual(
    [0, 1, 2].map(index => getGeneratedAttributeValues(sparsePathContext, index).pathId),
    [0, 1, 0]
);
assert.match(describeRouteRange(sparseIpv6.config), /2001:db8::\/64 → 2001:db8:0:4::\/64/);
const sparseIpv6Restored = restoreRouteWorkspace('ipv6', serializeRouteWorkspace('ipv6', [sparseIpv6], sparseIpv6.id));
assert.equal(sparseIpv6Restored.activeGroupId, sparseIpv6.id);
assert.equal(sparseIpv6Restored.groups[0].config.ipStep, '2');
assert.equal(compileRouteTreePayload(sparseIpv6Restored.groups[0].config).ipStep, '2');
for (const ipStep of [0, -1, '', 'invalid', 1.5, Number.MAX_SAFE_INTEGER + 1])
    assert.ok(validateRouteConfig({ ...sparseIpv6.config, ipStep }).ipStep, `invalid IPv6 step ${ipStep}`);
const ipv6Gap = createRouteGroup('ipv6', '间隙', {
    ...sparseIpv6.config,
    prefix: '2001:db8:0:1::1234',
    count: 2,
    nlriRules: []
});
assert.equal(findRouteGroupOverlap([sparseIpv6, ipv6Gap], sparseIpv6.id), null, 'IPv6 sparse gaps must not collide');
const ipv6Shared = createRouteGroup('ipv6', '实际重叠', { ...ipv6Gap.config, ipStep: 3 });
assert.ok(findRouteGroupOverlap([sparseIpv6, ipv6Shared], sparseIpv6.id));
assert.equal(
    findRouteGroupOverlap([sparseIpv6, { ...ipv6Shared, config: { ...ipv6Shared.config, count: 1 } }], sparseIpv6.id),
    null
);
assert.equal(
    findRouteGroupOverlap([sparseIpv6, { ...ipv6Shared, config: { ...ipv6Shared.config, mask: 65 } }], sparseIpv6.id),
    null
);
const ipv6Edge = { ...sparseIpv6.config, prefix: 'ffff:ffff:ffff:fffd::1234', count: 2 };
assert.deepEqual(validateRouteConfig(ipv6Edge), {});
assert.ok(validateRouteConfig({ ...ipv6Edge, count: 3 }).count, 'IPv6 subnet step overflow must be rejected');
assert.deepEqual(
    validateRouteConfig({ ...ipv6Edge, prefix: 'ffff:ffff:ffff:ffff:ffff:ffff:ffff:fffb', mask: 128, count: 3 }),
    {}
);
assert.ok(
    validateRouteConfig({ ...ipv6Edge, prefix: 'ffff:ffff:ffff:ffff:ffff:ffff:ffff:fffb', mask: 128, count: 4 }).count
);

const ipv6Number = value =>
    ipaddr
        .parse(value)
        .toByteArray()
        .reduce((total, byte) => total * 256n + BigInt(byte), 0n);
const ipv6String = value =>
    ipaddr
        .fromByteArray(Array.from({ length: 16 }, (_, i) => Number((value >> BigInt(120 - 8 * i)) & 255n)))
        .toString();
let sparseSeed = 41;
const sparseRandom = max => {
    sparseSeed = (sparseSeed * 1664525 + 1013904223) >>> 0;
    return sparseSeed % max;
};
for (let index = 0; index < 250; index++) {
    const groups = [0, 1].map(() => {
        const mask = [124, 126, 128][sparseRandom(3)];
        const subnet = 1n << BigInt(128 - mask);
        return createRouteGroup('ipv6', '稀疏差分', {
            prefix: ipv6String(
                ipv6Number('2001:db8::') + BigInt(sparseRandom(50)) * subnet + BigInt(sparseRandom(Number(subnet)))
            ),
            mask,
            count: sparseRandom(9) + 1,
            ipStep: sparseRandom(7) + 1,
            nlriRules: []
        });
    });
    const keys = group => {
        const subnet = 1n << BigInt(128 - group.config.mask);
        const start = (ipv6Number(group.config.prefix) / subnet) * subnet;
        return new Set(
            Array.from(
                { length: group.config.count },
                (_, i) => `${start + BigInt(i * group.config.ipStep) * subnet}/${group.config.mask}`
            )
        );
    };
    groups.forEach(group => assert.deepEqual(validateRouteConfig(group.config), {}));
    const left = keys(groups[0]);
    const right = keys(groups[1]);
    const expected = [...right].some(key => left.has(key));
    for (const active of groups) {
        const actual = findRouteGroupOverlap(groups, active.id);
        assert.equal(Boolean(actual), expected, `IPv6 sparse intersection ${index}`);
        if (actual) {
            const key = `${ipv6Number(actual.nlri.split('/')[0])}/${actual.mask}`;
            assert.ok(left.has(key) && right.has(key), 'reported IPv6 overlap must be an actual generated key');
        }
    }
}
const hugeIpv6 = createRouteGroup('ipv6', '大稀疏范围', {
    prefix: '2001:db8::',
    mask: 128,
    count: Number.MAX_SAFE_INTEGER,
    ipStep: 3,
    nlriRules: [],
    attributeRules: []
});
const hugeIpv6End = createRouteGroup('ipv6', '末尾', {
    prefix: ipv6String(ipv6Number(hugeIpv6.config.prefix) + 3n * BigInt(Number.MAX_SAFE_INTEGER - 1)),
    mask: 128,
    count: 1,
    ipStep: 1,
    nlriRules: [],
    attributeRules: []
});
assert.deepEqual(validateRouteConfig(hugeIpv6.config), {});
assert.ok(findRouteGroupOverlap([hugeIpv6, hugeIpv6End], hugeIpv6.id));
hugeIpv6End.config.prefix = '2001:db8::1';
assert.equal(findRouteGroupOverlap([hugeIpv6, hugeIpv6End], hugeIpv6.id), null, 'large IPv6 hull gaps remain disjoint');

function qp(name, ip, ipStep, dqpn, dqpnStep, count) {
    return createRouteGroup(name, 'qp', {
        prefix: `10.0.0.${ip}`,
        mask: 32,
        ipStep,
        count,
        nlriRules: [{ id: 'dqpn', type: 'dqpn', mode: 'increment', start: dqpn, step: dqpnStep }]
    });
}
const a = qp('ipv4-qp', 1, 2, 1, 3, 8);
const b = qp('ipv4-qp', 5, 4, 7, 6, 3);
assert.ok(findRouteGroupOverlap([a, b], a.id));
const different = qp('ipv4-qp', 5, 4, 8, 6, 3);
assert.equal(
    findRouteGroupOverlap([a, different], a.id),
    null,
    'equal prefixes with different DQPN are distinct NLRIs'
);
const noDqpn = createRouteGroup('ipv4-qp', 'absent', { ...a.config, nlriRules: [] });
const zeroDqpn = createRouteGroup('ipv4-qp', 'zero', {
    ...a.config,
    nlriRules: [{ id: 'zero', type: 'dqpn', mode: 'fixed', value: 0 }]
});
assert.equal(findRouteGroupOverlap([noDqpn, zeroDqpn], noDqpn.id), null);
assert.equal(
    findRouteGroupOverlap(
        [a, { ...b, config: { ...b.config, addressFamily: 9, prefix: '2001:db8::5', mask: 128 } }],
        a.id
    ),
    null
);
assert.ok(
    validateRouteConfig({
        ...a.config,
        ipStep: 0,
        nlriRules: [{ id: 'fixed', type: 'dqpn', mode: 'fixed', value: 1 }]
    }).count
);
assert.ok(validateRouteConfig({ ...a.config, ipStep: 0, nlriRules: [] }).count);
assert.ok(
    validateRouteConfig({
        ...a.config,
        ipStep: 0,
        nlriRules: [{ id: 'cycle', type: 'dqpn', mode: 'list', values: ['1', '2'] }]
    }).count
);
assert.ok(
    validateRouteConfig({
        ...a.config,
        nlriRules: [{ id: 'overflow', type: 'dqpn', mode: 'increment', start: 0xffffff, step: 1 }]
    })['rule:overflow']
);
const list = createRouteGroup('ipv4-qp', 'list', {
    ...a.config,
    nlriRules: [{ id: 'list', type: 'dqpn', mode: 'list', values: ['7', '2'] }]
});
assert.ok(findRouteGroupOverlap([list, b], list.id));

for (const profile of ['ipv4-qp', 'ipv6-qp']) {
    const legacyDqpnRules = [{ id: 'legacy-dqpn', type: 'dqpn', mode: 'increment', start: '100', step: '3' }];
    const legacyWorkspace = {
        routeWorkspace: {
            version: 1,
            profile,
            activeGroupId: 'legacy-fixed-ip',
            groups: [
                {
                    id: 'legacy-fixed-ip',
                    name: 'Legacy fixed IP',
                    config: {
                        addressFamily: getRouteProfile(profile).addressFamily,
                        prefix: profile === 'ipv4-qp' ? '10.0.0.99' : '2001:db8::99',
                        mask: profile === 'ipv4-qp' ? '32' : '128',
                        count: '3',
                        ipStep: '2',
                        routeGrowthMode: 'dqpn',
                        attributeRules: [],
                        nlriRules: legacyDqpnRules
                    }
                }
            ]
        }
    };
    const legacyRestored = restoreRouteWorkspace(profile, legacyWorkspace);
    const legacyGroup = legacyRestored.groups[0];
    assert.equal(legacyGroup.config.ipStep, 0, 'legacy DQPN-only growth must restore a fixed IP');
    assert.equal(Object.hasOwn(legacyGroup.config, 'routeGrowthMode'), false);
    assert.deepEqual(legacyGroup.config.nlriRules, legacyDqpnRules, 'migration preserves the DQPN generation rule');
    assert.deepEqual(validateRouteConfig(legacyGroup.config), {});
    const legacyPayload = compileRouteTreePayload(legacyGroup.config, legacyGroup);
    assert.equal(legacyPayload.ipStep, 0, 'the migrated payload must retain the fixed IP');
    assert.equal(Object.hasOwn(legacyPayload, 'routeGrowthMode'), false);
    assert.deepEqual(legacyPayload.nlriRules, legacyDqpnRules);
    const legacyContext = buildAttributeRuleContext(legacyPayload);
    assert.deepEqual(
        [0, 1, 2].map(index => getGeneratedAttributeValues(legacyContext, index).dqpn),
        [100, 103, 106]
    );
    const legacySaved = serializeRouteWorkspace(profile, legacyRestored.groups, legacyRestored.activeGroupId);
    assert.equal(legacySaved.ipStep, 0);
    assert.equal(Object.hasOwn(legacySaved, 'routeGrowthMode'), false);
    assert.deepEqual(restoreRouteWorkspace(profile, legacySaved), legacyRestored);

    const fixedIp = createRouteGroup(profile, 'fixed-ip', {
        count: 3,
        ipStep: 0,
        routeGrowthMode: 'ip',
        nlriRules: [{ id: 'dqpn', type: 'dqpn', mode: 'increment', start: 100, step: 3 }]
    });
    assert.deepEqual(validateRouteConfig(fixedIp.config), {});
    assert.equal(Object.hasOwn(fixedIp.config, 'routeGrowthMode'), false);
    const payload = compileRouteTreePayload(fixedIp.config);
    assert.equal(payload.ipStep, 0, 'numeric zero must remain a fixed IP');
    assert.equal(Object.hasOwn(payload, 'routeGrowthMode'), false);
    const context = buildAttributeRuleContext(payload);
    assert.deepEqual(
        [0, 1, 2].map(index => getGeneratedAttributeValues(context, index).dqpn),
        [100, 103, 106]
    );
    const restored = restoreRouteWorkspace(profile, serializeRouteWorkspace(profile, [fixedIp], fixedIp.id));
    assert.equal(restored.groups[0].config.ipStep, 0);
    assert.deepEqual(restored.groups[0].config.nlriRules, fixedIp.config.nlriRules);
    assert.equal(getRouteEditorConfig(fixedIp.config).ipGenerationMode, 'fixed');
    const incrementEditor = getRouteEditorConfig({ ...fixedIp.config, ipStep: '2' });
    assert.equal(incrementEditor.ipGenerationMode, 'increment');
    const selectedFixedIp = normalizeQpRouteIpChange(incrementEditor, {
        ...incrementEditor,
        ipGenerationMode: 'fixed'
    });
    assert.equal(selectedFixedIp.ipStep, '0', 'selecting fixed IP must stop prefix growth');
    assert.equal(Object.hasOwn(selectedFixedIp, 'ipGenerationMode'), false);
    assert.deepEqual(
        selectedFixedIp.nlriRules,
        fixedIp.config.nlriRules,
        'IP selection preserves independent DQPN rules'
    );
    const editorPayload = compileRouteTreePayload(getRouteEditorConfig(selectedFixedIp));
    assert.equal(editorPayload.ipStep, '0');
    assert.equal(
        Object.hasOwn(editorPayload, 'ipGenerationMode'),
        false,
        'editor-only choices must not reach the worker'
    );
    assert.deepEqual(editorPayload.nlriRules, fixedIp.config.nlriRules);
    const selectedGroup = { ...fixedIp, config: selectedFixedIp };
    const selectionSaved = serializeRouteWorkspace(profile, [selectedGroup], selectedGroup.id);
    const selectionRestored = restoreRouteWorkspace(profile, selectionSaved).groups[0];
    assert.equal(getRouteEditorConfig(selectionRestored.config).ipGenerationMode, 'fixed');
    assert.deepEqual(selectionRestored.config.nlriRules, fixedIp.config.nlriRules);
    const fixedEditor = getRouteEditorConfig(selectionRestored.config);
    const selectedIncrementIp = normalizeQpRouteIpChange(fixedEditor, {
        ...fixedEditor,
        ipGenerationMode: 'increment'
    });
    assert.equal(selectedIncrementIp.ipStep, '1', 'returning to increment must resume prefix growth');
    assert.deepEqual(selectedIncrementIp.nlriRules, fixedIp.config.nlriRules);
    const manualFixedIp = normalizeQpRouteIpChange(incrementEditor, { ...incrementEditor, ipStep: '0' });
    assert.equal(
        getRouteEditorConfig(manualFixedIp).ipGenerationMode,
        'fixed',
        'the existing zero-step input stays supported'
    );
    const overlap = createRouteGroup(profile, 'same-key', {
        ...fixedIp.config,
        count: 1,
        nlriRules: [{ id: 'fixed', type: 'dqpn', mode: 'fixed', value: 103 }]
    });
    assert.ok(findRouteGroupOverlap([fixedIp, overlap], fixedIp.id), 'fixed IP still checks DQPN keys');
    const fixedDqpn = createRouteGroup(profile, 'fixed-dqpn', {
        count: 3,
        ipStep: 2,
        nlriRules: [{ id: 'fixed', type: 'dqpn', mode: 'fixed', value: 42 }]
    });
    assert.deepEqual(validateRouteConfig(fixedDqpn.config), {});
    const fixedContext = buildAttributeRuleContext(compileRouteTreePayload(fixedDqpn.config));
    assert.deepEqual(
        [0, 1, 2].map(index => getGeneratedAttributeValues(fixedContext, index).dqpn),
        [42, 42, 42]
    );
    assert.ok(validateRouteConfig({ ...fixedDqpn.config, ipStep: -1 }).ipStep);
    assert.ok(validateRouteConfig({ ...fixedDqpn.config, ipStep: 0 }).count);
}

const rangeQpRules = [{ id: 'range-ip-dqpn', type: 'dqpn', mode: 'fixed', value: '1' }];
for (const startBit of [64, 80, 92, 96, 112]) {
    const rangeQp = createRouteGroup('ipv6-qp', `range-bit-${startBit}`, {
        prefix: '2001:db8::1234:0',
        mask: '128',
        count: '65536',
        ipStep: '1',
        ipGenerationMode: 'rangeIncrement',
        ipRangeStartBit: String(startBit),
        nlriRules: rangeQpRules,
        attributeRules: []
    });
    assert.deepEqual(validateRouteConfig(rangeQp.config), {}, `bit ${startBit} increment accepts its DIP range`);
    assert.equal(getRouteEditorConfig(rangeQp.config).ipGenerationMode, 'rangeIncrement');
    const rangePayload = compileRouteTreePayload(rangeQp.config, rangeQp);
    assert.equal(rangePayload.mask, '128');
    assert.equal(rangePayload.ipGenerationMode, 'rangeIncrement');
    assert.equal(rangePayload.ipRangeStartBit, String(startBit));
    assert.equal(rangePayload.ipStep, '1');
    assert.deepEqual(rangePayload.nlriRules, rangeQpRules, 'incrementing DIP preserves a fixed DQPN');
    const context = buildAttributeRuleContext(rangePayload);
    assert.deepEqual(
        [0, 1, 65535].map(index => getGeneratedAttributeValues(context, index).dqpn),
        [1, 1, 1]
    );
    const saved = serializeRouteWorkspace('ipv6-qp', [rangeQp], rangeQp.id);
    const restored = restoreRouteWorkspace('ipv6-qp', saved);
    assert.equal(restored.activeGroupId, rangeQp.id);
    assert.deepEqual(restored.groups[0].config, rangeQp.config);
    assert.deepEqual(compileRouteTreePayload(restored.groups[0].config, restored.groups[0]), rangePayload);
    assert.match(describeRouteRange(rangeQp.config), new RegExp(`bit ${startBit}.*127`));
    assert.match(describeRouteRange(rangeQp.config), /2001:db8::1234:0\/128/);
    assert.match(describeRouteRange(rangeQp.config), /2001:db8::1234:ffff\/128/);
    assert.ok(validateRouteConfig({ ...rangeQp.config, mask: '112' }).mask, 'bounded DIP increment uses /128');
    for (const invalidBit of [0, 63, 65, 91, 113, 127, 128, '', 'invalid', 92.5])
        assert.ok(
            validateRouteConfig({ ...rangeQp.config, ipRangeStartBit: invalidBit }).ipRangeStartBit,
            `unsupported increment start bit ${invalidBit} must be rejected`
        );
    for (const ipStep of ['0', '-1', '', 'invalid', '1.5'])
        assert.ok(validateRouteConfig({ ...rangeQp.config, ipStep }).ipStep, `invalid range step ${ipStep}`);
    for (const ipGenerationMode of ['fixed', 'increment']) {
        const editor = getRouteEditorConfig(rangeQp.config);
        const changed = normalizeQpRouteIpChange(editor, { ...editor, ipGenerationMode });
        assert.equal(getRouteEditorConfig(changed).ipGenerationMode, ipGenerationMode);
        assert.deepEqual(changed.nlriRules, rangeQpRules);
        const payload = compileRouteTreePayload(changed);
        assert.equal(Object.hasOwn(payload, 'ipGenerationMode'), false);
        assert.equal(Object.hasOwn(payload, 'ipRangeStartBit'), false);
    }
}
const rangeQpEditor = getRouteEditorConfig(
    createRouteGroup('ipv6-qp', 'range selection', { mask: '64', ipStep: '0', nlriRules: rangeQpRules }).config
);
const selectedRangeQp = normalizeQpRouteIpChange(rangeQpEditor, {
    ...rangeQpEditor,
    ipGenerationMode: 'rangeIncrement'
});
assert.equal(selectedRangeQp.mask, '128', 'choosing bounded increment selects a host route');
assert.equal(selectedRangeQp.ipGenerationMode, 'rangeIncrement');
assert.equal(selectedRangeQp.ipStep, '1', 'bounded increment starts with a positive step');
assert.equal(String(getRouteEditorConfig(selectedRangeQp).ipRangeStartBit), '112');
assert.deepEqual(selectedRangeQp.nlriRules, rangeQpRules, 'selecting a DIP range leaves DQPN fixed');
const rangeQpBoundary = {
    ...selectedRangeQp,
    prefix: '2001:db8::1234:0',
    ipRangeStartBit: '112',
    count: '65536'
};
assert.deepEqual(validateRouteConfig(rangeQpBoundary), {});
assert.ok(
    validateRouteConfig({ ...rangeQpBoundary, count: '65537' }).count,
    'low 16 bits cannot carry into fixed bits'
);
assert.deepEqual(validateRouteConfig({ ...rangeQpBoundary, prefix: '2001:db8::1234:fffe', count: '2' }), {});
assert.ok(validateRouteConfig({ ...rangeQpBoundary, prefix: '2001:db8::1234:fffe', count: '3' }).count);
assert.deepEqual(validateRouteConfig({ ...rangeQpBoundary, ipStep: '2', count: '32768' }), {});
assert.ok(validateRouteConfig({ ...rangeQpBoundary, ipStep: '2', count: '32769' }).count);
const rangeQp92Boundary = { ...rangeQpBoundary, ipRangeStartBit: '92', prefix: '2001:db8::f:ffff:fffe', count: '2' };
assert.deepEqual(validateRouteConfig(rangeQp92Boundary), {}, 'bit 92 supports a partial-hextet boundary');
assert.ok(validateRouteConfig({ ...rangeQp92Boundary, count: '3' }).count, 'bit 92 must preserve the high 92 bits');
assert.match(describeRouteRange(rangeQp92Boundary), /2001:db8::f:ffff:fffe\/128/);
assert.match(describeRouteRange(rangeQp92Boundary), /2001:db8::f:ffff:ffff\/128/);
const positiveRangeStep = normalizeQpRouteIpChange(
    { ...rangeQpEditor, ipStep: '3' },
    { ...rangeQpEditor, ipStep: '3', ipGenerationMode: 'rangeIncrement' }
);
assert.equal(positiveRangeStep.ipStep, '3', 'entering a DIP range preserves an existing positive step');
const rangeWithLegacyGrowth = createRouteGroup('ipv6-qp', 'legacy growth with explicit DIP range', {
    ...rangeQpBoundary,
    count: '3',
    ipStep: '2',
    routeGrowthMode: 'dqpn'
});
assert.equal(rangeWithLegacyGrowth.config.ipStep, '2', 'an explicit DIP range overrides obsolete growth settings');
assert.equal(Object.hasOwn(rangeWithLegacyGrowth.config, 'routeGrowthMode'), false);
const rangeLegacySaved = serializeRouteWorkspace('ipv6-qp', [rangeWithLegacyGrowth], rangeWithLegacyGrowth.id);
rangeLegacySaved.routeWorkspace.groups[0].config.routeGrowthMode = 'dqpn';
const restoredRangeWithLegacyGrowth = restoreRouteWorkspace('ipv6-qp', rangeLegacySaved).groups[0];
assert.equal(restoredRangeWithLegacyGrowth.config.ipStep, '2');
assert.deepEqual(validateRouteConfig(restoredRangeWithLegacyGrowth.config), {});

// Compare the bounded two-dimensional intersection with actual small NLRI sets.
let seed = 17;
const random = max => {
    seed = (seed * 1664525 + 1013904223) >>> 0;
    return seed % max;
};
for (let index = 0; index < 250; index++) {
    const groups = [0, 1].map(() =>
        qp('ipv4-qp', random(20) + 1, random(4) + 1, random(20), random(5) - 2, random(8) + 1)
    );
    const keys = group =>
        new Set(
            Array.from({ length: group.config.count }, (_, i) => {
                const rule = group.config.nlriRules[0];
                return `${Number(group.config.prefix.split('.').pop()) + group.config.ipStep * i}|${rule.start + rule.step * i}`;
            })
        );
    const left = keys(groups[0]);
    const expected = [...keys(groups[1])].some(key => left.has(key));
    const valid = groups.every(group => !Object.keys(validateRouteConfig(group.config)).length);
    if (valid) assert.equal(Boolean(findRouteGroupOverlap(groups, groups[0].id)), expected, `QP intersection ${index}`);
}

for (const profile of ['ipv4-mvpn', 'ipv6-mvpn']) {
    for (let routeType = 1; routeType <= 7; routeType++) {
        const first = createRouteGroup(profile, 'first', { routeType, count: 3 });
        const second = createRouteGroup(profile, 'second', { ...first.config, count: 1 });
        assert.deepEqual(validateRouteConfig(first.config), {});
        const payload = compileRouteTreePayload(first.config, first);
        assert.equal(Object.hasOwn(payload, 'prefix'), false);
        assert.equal(Object.hasOwn(payload, 'mask'), false);
        assert.ok(findRouteGroupOverlap([first, second], first.id), `MVPN Type ${routeType} shared key`);
        if (routeType === 4) {
            assert.equal(Object.hasOwn(payload, 'rd'), false);
            second.config.rd = '200:7';
            second.config.leafRouteKey = ` ${second.config.leafRouteKey.toUpperCase()} `;
            assert.ok(
                findRouteGroupOverlap([first, second], first.id),
                'Leaf key uses raw referenced NLRI, not an unused RD'
            );
            second.config.leafRouteKey = '020c000000c8000000010000ffff';
            assert.equal(findRouteGroupOverlap([first, second], first.id), null);
        } else {
            second.config.rd = '200:1';
            assert.equal(findRouteGroupOverlap([first, second], first.id), null);
        }
    }
}

const mdt = createRouteGroup('ipv4-mdt', 'PEs', { count: 2 });
const mdtPreview = getRouteNlriPreview(mdt.config);
assert.deepEqual(
    mdtPreview.rows.map(route => route.originatingRouterIp),
    ['192.0.2.1', '192.0.2.2']
);
assert.ok(mdtPreview.rows.every(route => route.groupIp === '232.1.1.1'));
for (const overrides of [{ rd: '65000:101' }, { groupIp: '232.1.1.2' }, { originatingRouterIp: '192.0.2.3' }]) {
    const other = createRouteGroup('ipv4-mdt', 'other', overrides);
    assert.equal(findRouteGroupOverlap([mdt, other], mdt.id), null);
}
assert.ok(findRouteGroupOverlap([mdt, createRouteGroup('ipv4-mdt')], mdt.id));
assert.ok(validateRouteConfig({ ...mdt.config, originatingRouterIp: '224.0.0.1' }).originatingRouterIp);
assert.ok(validateRouteConfig({ ...mdt.config, groupIp: '192.0.2.1' }).groupIp);
assert.ok(
    validateRouteConfig({
        ...mdt.config,
        groupIp: '239.255.255.255',
        nlriPatterns: { groupIp: { mode: 'increment', step: 1 } }
    }).groupIp
);
for (const [name, prefix, mask] of [
    ['ipv4-multicast', '0.0.0.0', 32],
    ['ipv6-multicast', '::', 128],
    ['ipv4-unreachability', '0.0.0.0', 32],
    ['ipv6-unreachability', '::', 128]
]) {
    const { config } = createRouteGroup(name, 'default', { prefix, mask: 0, count: 1 });
    assert.deepEqual(validateRouteConfig(config), {});
    assert.ok(validateRouteConfig({ ...config, mask: mask + 1 }).mask);
    assert.deepEqual(
        getRouteNlriPreview(config).rows.map(route => route.ip),
        [prefix]
    );
}

for (const [name, family, secondPrefix, invalidHop] of [
    ['ipv4-unreachability', 21, '192.0.2.2', '2001:db8::1'],
    ['ipv6-unreachability', 22, '2001:db8::2', '192.0.2.1']
]) {
    const group = createRouteGroup(name, 'default', { count: '2' });
    const { config } = group;
    assert.equal(config.addressFamily, family);
    assert.deepEqual(config.reporters, [{ reason: 9 }]);
    assert.equal(config.attributeRules.find(rule => rule.type === 'origin').value, 2);
    assert.equal(getRouteNlriPreview(config).rows[1].ip, secondPrefix);
    const hop = config.nlriRules.find(rule => rule.type === 'mpNextHop');
    const wrongFamily = { ...hop, mode: 'fixed', value: invalidHop };
    assert.ok(validateRouteConfig({ ...config, nlriRules: [wrongFamily] })[`rule:${hop.id}`]);
    const reporter = {
        routerId: '198.51.100.1',
        asn: '4200000000',
        reason: '64536',
        timestamp: '18446744073709551615'
    };
    config.reporters.push(reporter, { ...reporter });
    assert.deepEqual(validateRouteConfig(config), {});
    const saved = serializeRouteWorkspace(name, [group], group.id);
    assert.deepEqual(restoreRouteWorkspace(name, saved).groups, [group]);
    const payload = compileRouteTreePayload(config, group);
    const [record] = collectBgpGeneratedRoutes({ ...payload, routerId: '192.0.2.99', localAs: '65000' });
    assert.deepEqual(record.reporters, [
        { routerId: '192.0.2.99', asn: 65000, reason: 9 },
        { ...reporter, asn: 4200000000, reason: 64536 },
        { ...reporter, asn: 4200000000, reason: 64536 }
    ]);
    const columns = getGeneratedRouteColumns(config, [], [record], 1);
    assert.match(columns.find(column => column.key === 'reporters').customRender({ record }), /AS 4200000000/);
    assert.match(columns.find(column => column.key === 'reason').customRender({ record }), /Local Link Down.*64536/);
    assert.deepEqual(validateRouteConfig({ ...config, reporters: Array(51).fill(reporter) }), {});
    const migrated = createRouteGroup(name, 'legacy', {
        nlriRules: [hop, { type: 'addPath', value: 5 }],
        pathId: 5,
        addPathEnabled: true
    });
    assert.deepEqual(migrated.config.nlriRules, [hop]);
    assert.equal(migrated.config.pathId, undefined);
    assert.equal(migrated.config.addPathEnabled, undefined);
    assert.ok(!getRouteResultColumns(config, [{ type: 'addPath' }]).some(column => column.key === 'pathId'));
    const duplicate = createRouteGroup(name, 'same prefix', { reporters: [reporter] });
    assert.ok(findRouteGroupOverlap([group, duplicate], group.id));
    config.reporters = [];
    assert.deepEqual(validateRouteConfig(config), {});
    assert.deepEqual(compileRouteTreePayload(config, group).reporters, []);
    const cleared = serializeRouteWorkspace(name, [group], group.id);
    assert.deepEqual(restoreRouteWorkspace(name, cleared).groups, [group]);
    for (const reporters of [null, [{ reason: 65536 }], [{ timestamp: '18446744073709551616' }], [{}, { asn: 10 }]])
        assert.ok(validateRouteConfig({ ...config, reporters }).reporters);
}

const ipv6Mvpn = createRouteGroup('ipv6-mvpn', 'IPv6 multicast', {
    routeType: 3,
    originatingRouterIp: '192.0.2.1',
    groupIp: 'ff3e::ffff:ffff',
    count: 2
});
const ipv6MvpnPreview = getRouteNlriPreview(ipv6Mvpn.config);
assert.deepEqual(
    ipv6MvpnPreview.rows.map(row => row.groupIp),
    ['ff3e::ffff:ffff', 'ff3e::1:0:0']
);
assert.ok(ipv6MvpnPreview.range.includes('ff3e::1:0:0'));
assert.equal(ipv6MvpnPreview.rows[0].originatingRouterIp, '192.0.2.1');
const savedIpv6Mvpn = serializeRouteWorkspace('ipv6-mvpn', [ipv6Mvpn], ipv6Mvpn.id);
assert.deepEqual(restoreRouteWorkspace('ipv6-mvpn', savedIpv6Mvpn).groups, [ipv6Mvpn]);
assert.notEqual(restoreRouteWorkspace('ipv4-mvpn', savedIpv6Mvpn).groups[0].id, ipv6Mvpn.id);
assert.ok(validateRouteConfig({ ...ipv6Mvpn.config, groupIp: '239.1.1.1' }).groupIp);
assert.ok(validateRouteConfig({ ...ipv6Mvpn.config, sourceIp: '192.0.2.3' }).sourceIp);
assert.ok(validateRouteConfig({ ...ipv6Mvpn.config, groupIp: 'ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff' }).count);
const explicitIpv6Hop = ipv6Mvpn.config.nlriRules.find(rule => rule.type === 'mpNextHop');
assert.ok(explicitIpv6Hop.value.includes(':'));
assert.deepEqual(validateRouteConfig({ ...ipv6Mvpn.config, nlriRules: [{ ...explicitIpv6Hop, mode: 'fixed' }] }), {});
const mvpn5 = createRouteGroup('ipv4-mvpn', 'five', { routeType: 5 });
const mvpn5Unused = createRouteGroup('ipv4-mvpn', 'unused', {
    ...mvpn5.config,
    originatingRouterIp: '192.0.2.99',
    sourceAs: '8'
});
assert.ok(findRouteGroupOverlap([mvpn5, mvpn5Unused], mvpn5.id), 'non-wire fields must not evade overlap');
const mvpn6 = createRouteGroup('ipv4-mvpn', 'six', { routeType: 6 });
const mvpn6Other = createRouteGroup('ipv4-mvpn', 'other-rp', { ...mvpn6.config, sourceIp: '192.0.2.1' });
assert.equal(findRouteGroupOverlap([mvpn6, mvpn6Other], mvpn6.id), null);
assert.ok(validateRouteConfig({ ...mvpn6.config, rd: '70000:70000' }).rd);
assert.ok(validateRouteConfig({ ...mvpn6.config, groupIp: '255.255.255.255', count: 2 }).count);
assert.ok(validateRouteConfig({ ...mvpn6.config, routeType: 2, sourceAs: 0xffffffff, count: 2 }).count);

const legacyMvpnGroups = [
    { ...mvpn5, id: 'mvpn-group-5' },
    { ...mvpn6, id: 'mvpn-group-6' }
];
const activeMvpnGroupId = legacyMvpnGroups[1].id;
const savedMvpn = serializeRouteWorkspace('ipv4-mvpn', legacyMvpnGroups, activeMvpnGroupId);
assert.equal(savedMvpn.routeWorkspace.profile, 'ipv4-mvpn');
savedMvpn.routeWorkspace.profile = 'mvpn';
assert.deepEqual(restoreRouteWorkspace('ipv4-mvpn', savedMvpn), {
    groups: legacyMvpnGroups,
    activeGroupId: activeMvpnGroupId
});

// A held prefix can have several Path IDs, but a different group still owns the entire prefix.
const heldPrefixes = createRouteGroup('ipv6', 'held prefixes', {
    prefix: '2001:db8::',
    mask: 128,
    count: 6000000000,
    nlriPatterns: { prefix: { mode: 'increment', repeat: 2, step: 2 } },
    nlriRules: [{ type: 'addPath', mode: 'list', values: [10, 11] }]
});
const heldTail = createRouteGroup('ipv6', 'tail', {
    prefix: ipv6String(ipv6Number('2001:db8::') + 5999999998n),
    mask: 128,
    count: 1,
    nlriRules: []
});
assert.equal(findRouteGroupOverlap([heldPrefixes, heldTail], heldPrefixes.id).prefix, heldTail.config.prefix);
heldTail.config.prefix = ipv6String(ipv6Number(heldTail.config.prefix) + 1n);
assert.equal(findRouteGroupOverlap([heldPrefixes, heldTail], heldPrefixes.id), null);

const listed = createRouteGroup('ipv4-qp', 'listed', {
    prefix: '192.0.2.200',
    mask: 32,
    count: 2,
    nlriPatterns: { prefix: { mode: 'list', values: ['192.0.2.1', '192.0.2.2'] } },
    nlriRules: [{ type: 'dqpn', mode: 'fixed', value: 0 }]
});
const noQueue = createRouteGroup('ipv4-qp', 'no DQPN', { ...listed.config, nlriRules: [] });
assert.equal(findRouteGroupOverlap([listed, noQueue], listed.id), null);
assert.equal(findRouteGroupOverlap([listed, noQueue], noQueue.id), null);
assert.deepEqual(
    getRouteNlriPreview(listed.config).rows.map(row => row.ip),
    ['192.0.2.1', '192.0.2.2']
);
console.log('Route-family tree defaults, presence, payloads, saved workspaces and exact NLRI overlap tests passed');
