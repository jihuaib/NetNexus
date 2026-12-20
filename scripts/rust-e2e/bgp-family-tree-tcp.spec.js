const { test, expect, host } = require('./server');
const { startBgp, routes } = require('./bgp');
const ipaddr = require('ipaddr.js');

const attributes = [
    { type: 'origin', mode: 'fixed', value: 'IGP' },
    { type: 'asPath', mode: 'fixed', value: '65000' },
    { type: 'med', mode: 'increment', start: 10, step: 1 },
    { type: 'med', mode: 'fixed', value: 99 },
    { type: 'localPref', mode: 'fixed', value: 150 },
    { type: 'extendedCommunities', mode: 'fixed', value: 'rt:65000:100' }
];
function group(addressFamily, groupId, config) {
    return {
        groupId,
        groupName: 'Family ' + groupId,
        addressFamily,
        count: 2,
        nlriEncoding: 'mpReach',
        attributeRules: attributes,
        ...config
    };
}

async function session(app, family, name, afi, safi, { addPath = false, capability } = {}) {
    const n = await startBgp(app, [family]);
    await app.api('bgp/peers/ipv4', 'POST', {
        peerIp: host,
        peerAs: 65000,
        holdTime: 90,
        unreachabilityCapability: capability,
        openCap: addPath ? [1, 2, 65, 69] : [1, 2, 65],
        addressFamily: [family],
        addressFamilyConfig: { [family]: { sendAddPath: addPath } }
    });
    const peer = app.peer(
        'bgp',
        '--host',
        host,
        '--port',
        n,
        '--local-as',
        65000,
        '--address-family',
        name,
        ...(addPath ? ['--add-path-address-family', name] : []),
        ...(capability?.aggregation ? ['--unreachability-aggregation', '--unreachability-code', capability.code] : [])
    );
    await expect.poll(() => peer.events.map(e => e.event)).toContain('established');
    const open = peer.events.find(e => e.event === 'received-packet' && e.type === 1);
    expect(open.capabilities).toContainEqual(expect.objectContaining({ code: 1, afi, safi }));
    if (capability) {
        const { code, aggregation, enabled } = capability;
        expect(open.capabilities.filter(c => c.code === code || c.code === 250)).toEqual(
            enabled ? [expect.objectContaining({ code, aggregation })] : []
        );
        expect(open.capabilities.map(c => c.code)).not.toContain(69);
    }
    return async (resource, config, added, removed = 0) => {
        const mark = peer.events.length;
        const result = await app.api('bgp/' + resource, 'POST', config);
        const updates = () => peer.events.slice(mark).filter(e => e.event === 'received-update');
        const announced = () => updates().flatMap(e => e.mpReach?.nlri || []);
        const withdrawn = () => updates().flatMap(e => e.mpUnreach?.withdrawnRoutes || []);
        await expect
            .poll(
                async () => {
                    const invalid = updates().find(update => !update.valid);
                    if (invalid) throw new Error(invalid.error);
                    const peers = await app.api('bgp/peers');
                    const state = peers[family].find(row => row.peerIp === host);
                    if (state.peerState !== 'Established') throw new Error(state.lastError || state.peerState);
                    return [announced().length, withdrawn().length];
                },
                { message: name + ' ' + resource + ' announcement and withdrawal counts' }
            )
            .toEqual([added, removed]);
        for (const packet of updates()) {
            expect(packet.valid, packet.error).toBe(true);
            expect(packet.length).toBeLessThanOrEqual(4096);
            expect(packet.mpReach || packet.mpUnreach).toMatchObject({ afi, safi });
        }
        return { result, announced: announced(), withdrawn: withdrawn(), packets: updates().filter(e => e.mpReach) };
    };
}

const raw = rows => rows.map(row => row.rawNlri);
const addressHex = ip => Buffer.from(ipaddr.parse(ip).toByteArray()).toString('hex');

test('IPv6 MVPN advertises 128-bit source and group keys and withdraws the selected route', async ({ app }) => {
    const send = await session(app, 7, 'ipv6-mvpn', 2, 5);
    const sourceIp = '2001:db8:1::10';
    const groups = ['ff3e::ffff:ffff', 'ff3e::1:0:0'];
    const nextHop = '2001:db8:1::1';
    const config = group(7, 'ipv6-mvpn-wire', {
        routeType: 5,
        rd: '65000:100',
        sourceIp,
        groupIp: groups[0],
        nlriRules: [{ type: 'mpNextHop', mode: 'fixed', value: nextHop }]
    });
    const expected = groups.map(ip => '0000fde80000006480' + addressHex(sourceIp) + '80' + addressHex(ip));
    const sent = await send('routes/Ipv6Mvpn/announce', config, 2);
    for (const { mpReach } of sent.packets) expect(mpReach).toMatchObject({ nextHopLength: 16, nextHop });
    expect(sent.announced.map(route => route.routeType)).toEqual([5, 5]);
    expect(raw(sent.announced)).toEqual(expected);
    const rows = (await routes(app, 7)).list;
    expect(rows.map(route => addressHex(route.groupIp)).sort()).toEqual(groups.map(addressHex).sort());
    const route = rows.find(row => addressHex(row.groupIp) === addressHex(groups[0]));
    const detail = await app.api('bgp/routes/detail', 'POST', { addressFamily: 7, route });
    // The Rust RIB stores the type and length header in addition to the payload exposed by the peer.
    expect(detail.rawNlri).toBe('052a' + expected[0]);
    const single = await send('routes/Ipv6Mvpn/withdraw', { ...route, count: 1 }, 0, 1);
    expect(raw(single.withdrawn)).toEqual([expected[0]]);
    expect((await routes(app, 7)).total).toBe(1);
    const last = await send('groups/withdraw', { groupId: config.groupId }, 0, 1);
    expect(last.result.deleted).toBe(1);
    expect(raw(last.withdrawn)).toEqual([expected[1]]);
    expect((await routes(app, 7)).total).toBe(0);
});

test('IPv4 MVPN preserves Leaf references and replaces only the RD of Type 6 joins', async ({ app, page }) => {
    const send = await session(app, 6, 'ipv4-mvpn', 1, 5);
    const leafRouteKey = '020c0000fde8000000640000fde8';
    const leaf = group(6, 'mvpn-leaf-wire', {
        routeType: 4,
        leafRouteKey,
        originatingRouterIp: '192.0.2.10',
        nlriRules: [{ type: 'mpNextHop', mode: 'fixed', value: '192.0.2.200' }]
    });
    const path = 'routes/Ipv4Mvpn/announce';
    const leaves = await send(path, leaf, 2);
    expect(leaves.announced.map(r => r.routeType)).toEqual([4, 4]);
    expect(raw(leaves.announced)).toEqual([leafRouteKey + 'c000020a', leafRouteKey + 'c000020b']);
    expect((await routes(app, 6)).list.map(r => r.leafRouteKey)).toEqual([leafRouteKey, leafRouteKey]);
    const joins = group(6, 'mvpn-join-wire', {
        routeType: 6,
        rd: '065000:0100',
        sourceAs: 65001,
        sourceIp: '198.51.100.7',
        groupIp: '239.1.1.1',
        nlriRules: []
    });
    const initial = await send(path, joins, 2);
    for (const packet of initial.packets) expect(packet.mpReach.nextHopLength).toBe(0);
    expect(initial.announced.map(r => r.routeType)).toEqual([6, 6]);
    const expected = ['01', '02'].map(suffix => '0000fde8000000640000fde920c633640720ef0101' + suffix);
    expect(raw(initial.announced)).toEqual(expected);
    const before = await routes(app, 6);
    const token = await page.evaluate(() => sessionStorage.getItem('netnexus.session'));
    const collision = await page.request.post(app.origin + '/api/v2/bgp/' + path, {
        headers: { Origin: app.origin, Authorization: 'Bearer ' + token },
        data: { ...joins, groupId: 'mvpn-other-owner' }
    });
    expect(collision.status()).toBe(400);
    expect((await collision.json()).msg).toContain('路由已属于其他路由组「' + joins.groupName + '」');
    expect(await routes(app, 6)).toEqual(before);
    const replaced = await send(
        path,
        { ...joins, nlriPatterns: { rd: { mode: 'list', values: ['65000:101', '65000:102'] } } },
        2,
        2
    );
    expect(raw(replaced.withdrawn).sort()).toEqual(expected);
    expect(raw(replaced.announced)).toEqual(
        expected.map((hex, index) => {
            const nlri = Buffer.from(hex, 'hex');
            nlri.writeUInt32BE(101 + index, 4);
            return nlri.toString('hex');
        })
    );
    const removed = await send('groups/withdraw', { groupId: leaf.groupId }, 0, 2);
    expect(removed.result.deleted).toBe(2);
    expect(raw(removed.withdrawn)).toEqual(raw(leaves.announced));
    expect((await routes(app, 6)).list.map(r => r.rd)).toEqual(['65000:101', '65000:102']);
});

for (const [family, name, method, afi, safi, config, sample] of [
    [16, 'ipv4-multicast', 'Ipv4Multicast', 1, 2, { prefix: '192.0.2.1', mask: 32 }, '192.0.2.2'],
    [17, 'ipv6-multicast', 'Ipv6Multicast', 2, 2, { prefix: '2001:db8::', mask: 64 }, '2001:db8:0:1::'],
    [
        20,
        'ipv4-mdt',
        'Ipv4Mdt',
        1,
        66,
        { rd: '65000:100', originatingRouterIp: '192.0.2.1', groupIp: '232.1.1.1' },
        '232.1.1.1'
    ]
]) {
    test(name + ' negotiates and withdraws two distinct routes over TCP', async ({ app }) => {
        const send = await session(app, family, name, afi, safi);
        const groupId = name + '-wire';
        const sent = await send('routes/' + method + '/announce', { ...config, groupId, count: 2 }, 2);
        const stored = await routes(app, family);
        expect(stored.total).toBe(2);
        if (safi === 66) {
            expect(stored.list[0].groupIp).toBe(sample);
            expect(raw(sent.announced)).toEqual([
                '0000fde800000064c0000201e8010101',
                '0000fde800000064c0000202e8010102'
            ]);
        } else {
            expect(stored.list.map(r => r.ip)).toEqual([config.prefix, sample]);
            expect(sent.announced.map(r => r.prefix).sort()).toEqual([config.prefix, sample].sort());
        }
        const removed = await send('groups/withdraw', { groupId }, 0, 2);
        expect(removed.withdrawn).toEqual(sent.announced);
        expect((await routes(app, family)).total).toBe(0);
    });
}

for (const [afi, mode] of [
    [1, 'A=1'],
    [2, 'A=0'],
    [1, 'disabled']
]) {
    const name = afi === 1 ? 'ipv4-unreachability' : 'ipv6-unreachability';
    test(
        name + ' with OPEN capability ' + mode + ' preserves repeated reporters only on announcements',
        async ({ app }) => {
            const family = afi === 1 ? 21 : 22;
            const method = afi === 1 ? 'Ipv4Unreachability' : 'Ipv6Unreachability';
            const capability = {
                enabled: mode !== 'disabled',
                code: mode === 'A=1' ? 251 : 250,
                aggregation: mode === 'A=1'
            };
            const send = await session(app, family, name, afi, 81, { capability });
            const groupId = name + '-wire';
            const local = { routerId: '192.0.2.1', asn: 65000, reason: 9 };
            const extra = { routerId: '198.51.100.8', asn: 65001, reason: 7, timestamp: '1733789400' };
            const prefixes = afi === 1 ? ['192.0.2.1', '192.0.2.2'] : ['2001:db8::1', '2001:db8::2'];
            const sent = await send(
                'routes/' + method + '/announce',
                { groupId, prefix: prefixes[0], count: 2, reporters: [{ reason: 9 }, extra, extra] },
                2
            );
            expect(sent.announced.map(r => r.prefix)).toEqual(prefixes);
            for (const route of sent.announced) expect(route.reporters).toEqual([local, extra, extra]);
            expect((await routes(app, family)).list.map(r => r.ip)).toEqual(prefixes);
            const removed = await send('groups/withdraw', { groupId }, 0, 2);
            expect(removed.withdrawn.map(r => r.prefix)).toEqual(prefixes);
            for (const route of removed.withdrawn) expect(route.reporters).toBeUndefined();
            expect((await routes(app, family)).total).toBe(0);
        }
    );
}

test('IPv6 peer restores and validates its Unreachability OPEN capability', async ({ page, app }) => {
    const families = [2, 22];
    const capabilities = [1, 2, 65];
    const capabilityCode = 250;
    await startBgp(app, families);
    const doc = 'bgp/config/Ipv6PeerConfig';
    await app.api(
        doc,
        'PUT',
        {
            peerIpv6: '2001:db8::1',
            peerIpv6As: '65001',
            holdTimeIpv6: '90',
            openCapIpv6: [...capabilities, capabilityCode],
            addressFamilyIpv6: families,
            addressFamilyConfig: { 22: { sendAddPath: true, forwardUnreachability: true } }
        },
        (await app.api(doc)).revision
    );
    await app.goto('bgp/bgp-peer-config');
    const tab = page.getByRole('tab', { name: 'IPv6邻居', exact: true });
    await tab.click();
    const code = page.getByTestId('bgp-ipv6-peer-unreachability-code');
    const aggregation = page.getByTestId('bgp-ipv6-peer-unreachability-aggregation');
    await expect(aggregation.getByRole('checkbox')).toBeChecked();
    await expect(code).toHaveValue(String(capabilityCode));
    for (const invalid of ['0', '256', '-1', '1.2', 'abc', '']) {
        await code.fill(invalid);
        await expect(page.getByText('不可达能力 Code 必须是 1–255 的整数')).toBeVisible();
    }
    for (const reserved of [1, 2, 5, 9, 65, 69]) {
        await code.fill(String(reserved));
        await expect(page.getByText(`Code ${reserved} 与标准 OPEN 能力冲突`)).toBeVisible();
    }
    const save = page.getByTestId('bgp-config-ipv6-peer-button');
    await save.click();
    await expect(page.locator('.nn-toast-error')).toBeVisible();
    expect((await app.api(doc)).config.unreachabilityCapability).toBeUndefined();
    await code.fill('255');
    await aggregation.click();
    await save.click();
    await expect
        .poll(async () => (await app.api(doc)).config.unreachabilityCapability)
        .toEqual({ enabled: true, code: 255, aggregation: false });
    expect((await app.api(doc)).config.openCapIpv6).toEqual(capabilities);
    expect((await app.api(doc)).config.addressFamilyConfig[22]).toBeUndefined();
    await page.reload();
    await tab.click();
    await expect(code).toHaveValue('255');
    await expect(aggregation.getByRole('checkbox')).not.toBeChecked();
});

test('IPv6 sends every ADD-PATH prefix with explicit MP next hop, SRv6 and repeated attributes', async ({ app }) => {
    const send = await session(app, 2, 'ipv6-unc', 2, 1, { addPath: true });
    const config = group(2, 'ipv6-wire', {
        prefix: '2001:db8:600::1',
        mask: '128',
        count: 6,
        nlriPatterns: { prefix: { mode: 'increment', step: 1, repeat: 2 } },
        nlriRules: [
            { type: 'mpNextHop', mode: 'fixed', value: '2001:db8::200' },
            { type: 'addPath', mode: 'increment', start: 0, step: 1, cycle: 2 }
        ],
        attributeRules: [
            ...attributes,
            { type: 'srPolicy', mode: 'fixed', value: { segments: [16000] } },
            {
                type: 'srv6',
                mode: 'fixed',
                value: '2001:db8:880::1',
                endpointBehavior: 18,
                locatorBlockLength: 48,
                locatorNodeLength: 16,
                functionLength: 16,
                argumentLength: 0,
                transpositionLength: 0,
                transpositionOffset: 0
            }
        ]
    });

    const path = 'routes/Ipv6/announce';
    const { packets, announced: nlri } = await send(path, config, 6);
    expect(nlri.map(route => `${route.prefix}#${route.pathId}`).sort()).toEqual([
        '2001:db8:600::1#0',
        '2001:db8:600::1#1',
        '2001:db8:600::2#0',
        '2001:db8:600::2#1',
        '2001:db8:600::3#0',
        '2001:db8:600::3#1'
    ]);
    for (const update of packets) {
        expect(update.mpReach.nextHop).toBe('2001:db8::200');
        expect(update.mpReach.nextHopLength).toBe(16);
        const med = update.pathAttributes
            .filter(a => a.typeCode === 4)
            .map(a => Buffer.from(a.valueHex, 'hex').readUInt32BE(0));
        expect(med).toHaveLength(2);
        expect(med[1]).toBe(99);
        expect(update.pathAttributes.find(attr => attr.typeCode === 23).valueHex).toBe(
            '000f000c800009000106000003e800ff'
        );
        expect(update.prefixSid.srv6Services[0].sidInfos[0]).toMatchObject({
            sid: '2001:db8:880::1',
            endpointBehavior: 18
        });
    }

    const rows = await routes(app, 2);
    expect(rows.total).toBe(6);
    expect(rows.list.every(route => route.mpNextHop === '2001:db8::200')).toBe(true);
    const replaced = await send(path, { ...config, attributeRules: attributes }, 6);
    for (const update of replaced.packets)
        expect(update.pathAttributes.some(attr => [23, 40].includes(attr.typeCode))).toBe(false);
    const removed = await send('groups/withdraw', { groupId: config.groupId }, 0, 6);
    expect(removed.result.deleted).toBe(6);
    expect(removed.withdrawn).toEqual(nlri);
    expect((await routes(app, 2)).total).toBe(0);
});

for (const [family, afi, name, method, base, mask] of [
    [8, 1, 'ipv4-qp', 'Ipv4Qp', '198.51.100.', 32],
    [9, 2, 'ipv6-qp', 'Ipv6Qp', '2001:db8:100::', 128]
]) {
    test(name + ' keeps DQPN and BSID separate while replacing the generated snapshot', async ({ app }) => {
        const send = await session(app, family, name, afi, 241);
        const path = 'routes/' + method + '/announce';
        const groupId = name + '-wire';
        const bsids = ['2001:db8::a', '2001:db8::b'];
        const config = group(family, groupId, {
            prefix: base + '1',
            mask,
            count: 3,
            routeGrowthMode: 'ip_dqpn',
            ipStep: 2,
            nlriRules: [
                { type: 'dqpn', mode: 'increment', start: 7, step: 3 },
                { type: 'bsid', mode: 'list', values: bsids }
            ]
        });
        const sent = await send(path, config, 3);
        expect(sent.announced.map(r => r.dqpn).sort((a, b) => a - b)).toEqual([7, 10, 13]);
        expect(new Set(sent.packets.map(p => p.mpReach.nextHop))).toEqual(new Set(bsids));
        const snapshot = await routes(app, family);
        expect(snapshot.list.map(r => r.dqpn)).toEqual([7, 10, 13]);
        expect(snapshot.list.map(r => r.ip)).toEqual([base + '1', base + '3', base + '5']);
        const empty = await send(path, { ...config, routeGrowthMode: 'ip', count: 2, nlriRules: [] }, 2, 3);
        for (const packet of empty.packets) expect(packet.mpReach.nextHopLength).toBe(0);
        expect(empty.announced.every(r => r.dqpn === undefined || r.dqpn === null)).toBe(true);
        const absent = await routes(app, family);
        expect(absent.total).toBe(2);
        for (const row of absent.list) expect(row).toMatchObject({ dqpn: null, mpNextHop: null });
        const automatic = await send(
            path,
            {
                ...config,
                routeGrowthMode: 'dqpn',
                count: 2,
                nlriRules: [
                    { type: 'dqpn', mode: 'increment', start: 100, step: 1 },
                    { type: 'bsid', mode: 'auto' }
                ]
            },
            2,
            2
        );
        for (const packet of automatic.packets) {
            expect(packet.mpReach.nextHopLength).toBe(16);
            expect(['::ffff:7f00:1', '::ffff:127.0.0.1']).toContain(packet.mpReach.nextHop);
        }
        expect(automatic.announced.map(r => r.prefix)).toEqual([config.prefix, config.prefix]);
        expect((await app.api('bgp/groups')).groups).toEqual([expect.objectContaining({ groupId, routeCount: 2 })]);
        const cleared = await send('groups/withdraw', { groupId }, 0, 2);
        expect(cleared.withdrawn).toEqual(automatic.announced);
        expect((await routes(app, family)).total).toBe(0);
    });
}
