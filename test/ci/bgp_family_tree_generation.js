const assert = require('node:assert/strict');
const fs = require('fs');
const os = require('os');
const path = require('path');
const ipaddr = require('ipaddr.js');
process.env.NODE_ENV = 'test';
const WorkerMessageHandler = require('../../electron/worker/core/workerMessageHandler');
WorkerMessageHandler.prototype.init = function initForTest() {};
const BgpWorker = require('../../electron/worker/bgp/bgpWorker');
const BgpInstance = require('../../electron/worker/bgp/bgpInstance');
const BgpPeer = require('../../electron/worker/bgp/bgpPeer');
const BgpRouteSqliteStore = require('../../electron/worker/bgp/bgpRouteSqliteStore');
const BgpConst = require('../../electron/const/bgpConst');
const { getAfiAndSafi } = require('../../electron/utils/bgp/bgpUtils');
const { parseBgpPacket } = require('../../electron/utils/bgp/bgpPacketParser');
const {
    buildAttributeRuleContext,
    getGeneratedAttributeValues
} = require('../../electron/utils/bgp/simulator/bgpAttributeRules');
const family = BgpConst.BGP_ADDR_FAMILY;
const type = BgpConst.BGP_PATH_ATTR;
const safiType = BgpConst.BGP_SAFI_TYPE;

function fixture(dbPath, addressFamily) {
    const worker = new BgpWorker();
    const store = new BgpRouteSqliteStore(dbPath);
    const { afi, safi } = getAfiAndSafi(addressFamily);
    const instance = new BgpInstance(0, afi, safi, store);
    worker.routeStore = store;
    worker.bgpInstanceMap.set(instance.instanceKey, instance);
    const sent = [];
    const responses = [];
    worker.messageHandler.sendSuccessResponse = (_id, data) => responses.push(data);
    worker.messageHandler.sendErrorResponse = (_id, message) => {
        throw new Error(message);
    };
    const session = {
        localIp: '192.0.2.254',
        localAs: 65000,
        peerIp: '192.0.2.1',
        peerType: BgpConst.BGP_PEER_TYPE.PEER_TYPE_EBGP,
        localCapFlags: BgpConst.BGP_CAP_FLAGS.FOUR_OCTET_AS | BgpConst.BGP_CAP_FLAGS.ADD_PATH,
        isAddPathSendEnabled: () => safi === 1 || safi === 4,
        buildBgpMessageHeader(length, packetType) {
            const header = Buffer.alloc(BgpConst.BGP_HEAD_LEN, 0xff);
            header.writeUInt16BE(length, BgpConst.BGP_MARKER_LEN);
            header[BgpConst.BGP_MARKER_LEN + 2] = packetType;
            return header;
        },
        processCustomPkt: hex => Buffer.from(hex, 'hex'),
        sendRoute: buffer => sent.push(Buffer.from(buffer))
    };
    const peer = new BgpPeer(session, instance);
    peer.peerState = BgpConst.BGP_PEER_STATE.ESTABLISHED;
    instance.peerMap.set(session.peerIp, peer);
    const method = {
        [safiType.SAFI_UNICAST]: 'generateRoutes',
        [safiType.SAFI_LABEL_UNICAST]: 'generateRoutes',
        [safiType.SAFI_QP]: 'generateQpRoutes',
        [safiType.SAFI_MULTICAST]: 'generateMulticastRoutes',
        [safiType.SAFI_MDT]: 'generateMulticastRoutes',
        [safiType.SAFI_MVPN]: 'generateMvpnRoutes',
        [safiType.SAFI_VPN]: 'generateVpnEvpnRoutes',
        [safiType.SAFI_EVPN]: 'generateVpnEvpnRoutes',
        [safiType.SAFI_SR_POLICY]: 'generateSrPolicyRoutes'
    }[safi];
    return {
        worker,
        store,
        instance,
        peer,
        sent,
        responses,
        generate(groupId, config = {}) {
            return worker[method]('generate', {
                addressFamily,
                groupId,
                groupName: groupId,
                prefix: afi === 1 ? '10.100.0.1' : '2001:db8:100::1',
                mask: afi === 1 ? 32 : 128,
                count: 3,
                routeGrowthMode: 'ip_dqpn',
                attributeRules: [],
                nlriRules: [],
                ...config
            });
        },
        rows: () => Array.from(instance.routeMap.values()),
        packets: () =>
            sent.map(buffer => {
                const packet = parseBgpPacket(buffer, {
                    asnSize: 4,
                    getAddPathReceiveInfo: () => ({ enabled: safi === 1 || safi === 4 })
                });
                assert.ok(packet.valid, packet.error);
                return packet;
            })
    };
}
const attrs = (f, code) => f.packets().flatMap(packet => packet.pathAttributes.filter(attr => attr.typeCode === code));
const reached = f => attrs(f, type.MP_REACH_NLRI).flatMap(attr => attr.mpReach.nlri);
const withdrawn = f => attrs(f, type.MP_UNREACH_NLRI).flatMap(attr => attr.mpUnreach.withdrawnRoutes);
const rawReached = f => attrs(f, type.MP_REACH_NLRI).map(attr => attr.value.subarray(5 + attr.value[3]));
const medNodes = [
    { type: 'med', value: 10 },
    { type: 'med', value: 20, enabled: false }
];

async function testCommonTunnelAttributes(directory) {
    const label = { type: 'label', value: 16000 };
    const hop = { type: 'mpNextHop', mode: 'auto' };
    const vpn = { nlriRules: [{ type: 'rd', value: '65000:10' }, label, hop] };
    const mvpn = { routeType: 1, rd: '65000:10' };
    const policy = { distinguisher: 1, color: 100, nlriRules: [hop] };
    const sid = { type: 'srv6', value: '2001:db8:1::1' };
    for (const [addressFamily, fields] of [
        [family.IPV4_UNC, {}],
        [family.IPV6_UNC, {}],
        [family.IPV4_LABEL_UNICAST, { nlriRules: [label] }],
        [family.IPV4_QP, {}],
        [family.IPV6_QP, {}],
        [family.IPV4_MVPN, { ...mvpn, originatingRouterIp: '192.0.2.1' }],
        [family.IPV6_MVPN, { ...mvpn, originatingRouterIp: '2001:db8::1' }],
        [family.VPNV4, vpn],
        [family.VPNV6, vpn],
        [family.L2VPN_EVPN, { ...vpn, routeType: 2, encapsulationType: 'mpls', macAddress: '02:00:00:00:00:01' }],
        [family.IPV4_SR_POLICY, { ...policy, endpoint: '192.0.2.1' }],
        [family.IPV6_SR_POLICY, { ...policy, endpoint: '2001:db8::1' }]
    ]) {
        const f = fixture(path.join(directory, `tunnel-${addressFamily}.sqlite`), addressFamily);
        try {
            const native = f.instance.safi === safiType.SAFI_SR_POLICY;
            const segments = f.instance.afi === 2 ? ['2001:db8:a::1', '2001:db8:b::2'] : [16001, 16002];
            const tunnel = { segments, preference: 150, weight: 8, bindingSid: 16003 };
            const config = native
                ? { ...tunnel, attributeRules: [sid] }
                : { attributeRules: [sid, { type: 'srPolicy', mode: 'fixed', value: tunnel }] };
            await f.generate('tunnel', { count: 1, ...fields, ...config });
            assert.equal(f.sent.length, 1, `expected one UPDATE for address family ${addressFamily}`);
            const [route] = f.rows();
            const detail = route.getRouteInfo(f.instance.getRouteAttr(route));
            assert.equal(detail.srv6Sid, sid.value);
            assert.deepEqual(detail.segments, segments);
            assert.equal(attrs(f, type.PREFIX_SID)[0].prefixSid.srv6Services[0].sidInfos[0].sid, sid.value);
            const tunnels = attrs(f, type.TUNNEL_ENCAPSULATION).flatMap(attr => attr.tunnelEncapsulation.tlvs);
            assert.equal(tunnels.length, 1);
            assert.equal(tunnels[0].tunnelType, 15);
            const [preference, binding, list] = tunnels[0].subTlvs;
            assert.equal(preference.value, tunnel.preference);
            assert.equal(binding.value, tunnel.bindingSid);
            assert.deepEqual(
                list.subTlvs.map(tlv => tlv.value),
                [tunnel.weight, ...segments]
            );
            assert.deepEqual(
                attrs(f, type.COMMUNITY).flatMap(attr => attr.communities.map(community => community.value)),
                native ? [0xffffff02] : [],
                'only SR Policy NLRI adds NO_ADVERTISE'
            );
            const [update] = f.sent.splice(0);
            f.peer.sendRoute();
            assert.deepEqual(f.sent, [update], 'replay must retain both configured attributes');
        } finally {
            f.store.close();
        }
    }
    const compile = (...lists) =>
        buildAttributeRuleContext({
            addressFamily: family.IPV4_UNC,
            attributeRules: lists.map(segments => ({ type: 'srPolicy', value: { segments } }))
        });
    assert.throws(() => compile([]), /段/);
    assert.throws(() => compile([16000, '2001:db8::1']), /段/);
    assert.throws(() => compile([16000], [16001]), /重复/);
}

async function testMulticast(directory) {
    const mdt = { rd: '65000:100', originatingRouterIp: '192.0.2.1', groupIp: '232.1.1.1' };
    for (const [addressFamily, afi, safi, fields, wire] of [
        [family.IPV4_MULTICAST, 1, 2, { prefix: '192.0.2.5', mask: 24 }, '18c0000218c00003'],
        [family.IPV6_MULTICAST, 2, 2, { prefix: '2001:db8::1', mask: 48 }, '3020010db800003020010db80001'],
        [family.IPV4_MDT, 1, 66, mdt, '800000fde800000064c0000201e8010101800000fde800000064c0000202e8010101']
    ]) {
        const dbPath = path.join(directory, 'multicast-' + addressFamily + '.sqlite');
        let f = fixture(dbPath, addressFamily);
        const config = { ...fields, count: 2, nlriRules: [{ type: 'mpNextHop', mode: 'auto' }] };
        try {
            await f.generate('multicast', config);
            const [reach] = attrs(f, type.MP_REACH_NLRI);
            assert.equal(reach.mpReach.afi, afi);
            assert.equal(reach.mpReach.safi, safi);
            assert.equal(reach.value[3], afi === 2 ? 16 : 4);
            assert.equal(rawReached(f)[0].toString('hex'), wire);
            assert.equal(reached(f).length, 2);
            f.store.close();
            f = fixture(dbPath, addressFamily);
            f.peer.sendRoute();
            assert.equal(rawReached(f)[0].toString('hex'), wire);
            const row = f.rows()[0];
            f.worker.getRouteDetail('detail', { addressFamily, route: row });
            const detail = f.responses.at(-1);
            if (safi === 66) {
                assert.equal(detail.groupIp, mdt.groupIp);
                await f.generate('another-group', { ...config, groupIp: '232.1.1.2' });
                assert.equal(f.rows().length, 4);
                await f.worker.withdrawRouteGroup('remove', { groupId: 'another-group' });
            } else {
                assert.equal(detail.ip, reached(f)[0].prefix);
                assert.equal(detail.mask, fields.mask);
            }
            f.sent.length = 0;
            f.worker.deleteRoute('delete', { ...detail, addressFamily, prefix: detail.ip, count: 1 });
            assert.equal(f.rows().length, 1);
            await f.worker.withdrawRouteGroup('clear', { groupId: 'multicast' });
            assert.equal(f.rows().length, 0);
            assert.equal(withdrawn(f).length, 2);
            assert.equal(
                Buffer.concat(attrs(f, type.MP_UNREACH_NLRI).map(attr => attr.value.subarray(3))).toString('hex'),
                wire
            );
        } finally {
            f.store.close();
        }
    }
}

async function testPrefixStep(directory, addressFamily) {
    const dbPath = path.join(directory, `prefix-step-${addressFamily}.sqlite`);
    let f = fixture(dbPath, addressFamily);
    const ipv6 = addressFamily === family.IPV6_UNC;
    const labeled = addressFamily === family.IPV4_LABEL_UNICAST;
    const prefix = index => (ipv6 ? `2001:db8:110:${index}::` : `10.110.${index}.0`);
    const mask = ipv6 ? 64 : 24;
    const nlriRules = [{ type: 'addPath', count: 2 }];
    if (labeled) nlriRules.push({ type: 'label', value: 16000 });
    const config = { prefix: ipv6 ? `${prefix(1)}9` : '10.110.1.9', mask, count: 4, nlriRules };
    const wireRoutes = withdrawal =>
        f.packets().flatMap(packet => {
            const mp = packet.pathAttributes.find(
                attr => attr.typeCode === (withdrawal ? type.MP_UNREACH_NLRI : type.MP_REACH_NLRI)
            );
            return withdrawal
                ? mp?.mpUnreach.withdrawnRoutes || packet.withdrawnRoutes || []
                : mp?.mpReach.nlri || packet.nlri || [];
        });
    const identities = routes => routes.map(route => [route.ip || route.prefix, route.pathId]).sort();
    const expected = indexes =>
        indexes
            .flatMap(index => [
                [prefix(index), 0],
                [prefix(index), 1]
            ])
            .sort();
    try {
        await f.generate('step', config);
        assert.deepEqual(identities(f.rows()), expected([1, 2]), 'the omitted step remains one subnet');
        assert.deepEqual(identities(wireRoutes(false)), expected([1, 2]));
        f.sent.length = 0;
        await f.generate('step', { ...config, count: 6, ipStep: 2 });
        const generated = expected([1, 3, 5]);
        assert.deepEqual(identities(f.rows()), generated, 'step two advances subnets, independently of path count');
        assert.deepEqual(identities(wireRoutes(false)), generated, 'all six generated paths must reach the wire');
        assert.deepEqual(identities(wireRoutes(true)), expected([2]), 'replacement withdraws the old skipped subnet');
        assert.ok(f.sent.every(buffer => buffer.length <= 4096));
        if (labeled) assert.ok(wireRoutes(false).every(route => route.labels[0].label === 16000));
        const snapshot = f.store.getRouteGroupRoutes('step');
        for (const ipStep of [1.5, Infinity]) {
            f.sent.length = 0;
            assert.throws(() => f.generate('step', { ...config, ipStep }), /步长.*整数/);
            assert.deepEqual(f.store.getRouteGroupRoutes('step'), snapshot);
            assert.equal(f.sent.length, 0, 'invalid step must not modify or advertise the old snapshot');
        }
        f.sent.length = 0;
        assert.throws(
            () =>
                f.generate('step', {
                    ...config,
                    prefix: ipv6 ? 'ffff:ffff:ffff:fffe::' : '255.255.254.0',
                    ipStep: 2
                }),
            /递增超出(?:地址)?范围/
        );
        assert.deepEqual(f.store.getRouteGroupRoutes('step'), snapshot);
        assert.equal(f.sent.length, 0, 'overflow validation must happen before withdrawals or inserts');
        f.store.close();
        f = fixture(dbPath, addressFamily);
        f.peer.sendRoute();
        assert.deepEqual(
            identities(wireRoutes(false)),
            generated,
            'SQLite replay preserves the actual stepped snapshot'
        );
        f.sent.length = 0;
        await f.worker.withdrawRouteGroup('edited-draft', {
            groupId: 'step',
            prefix: 'invalid-draft',
            ipStep: 999,
            count: 1,
            nlriRules: []
        });
        assert.deepEqual(
            identities(wireRoutes(true)),
            generated,
            'withdrawal uses saved routes instead of draft stride'
        );
        assert.equal(f.rows().length, 0);
        f.sent.length = 0;
        await f.generate('import', {
            ...config,
            prefix: 'not-used',
            mask: -1,
            count: 999,
            ipStep: 0,
            nlriRules: labeled ? [{ type: 'label', value: 16000 }] : [],
            routes: [
                { ip: prefix(8), mask, pathId: 7 },
                { ip: prefix(10), mask, pathId: 9 }
            ]
        });
        const imported = [
            [prefix(8), 7],
            [prefix(10), 9]
        ].sort();
        assert.deepEqual(
            identities(f.rows()),
            imported,
            'explicit imports ignore prefix generation fields and keep path IDs'
        );
        assert.deepEqual(identities(wireRoutes(false)), imported);
        await f.worker.withdrawRouteGroup('import-remove', { groupId: 'import' });
        await f.generate('owner', { ...config, prefix: prefix(5), count: 2 });
        const ownedSnapshot = f.store.getRouteGroupRoutes('owner');
        f.sent.length = 0;
        assert.throws(() => f.generate(undefined, { ...config, count: 6, ipStep: 2 }), /conflicts/);
        assert.deepEqual(f.store.getRouteGroupRoutes('owner'), ownedSnapshot);
        assert.equal(f.rows().length, 2, 'unmanaged tree ownership must preflight every stepped prefix');
        assert.equal(f.sent.length, 0, 'a late stepped collision cannot partly insert or advertise earlier prefixes');
        f.generate(undefined, { ...config, prefix: prefix(2), ipStep: 2 });
        assert.deepEqual(
            identities(wireRoutes(false)),
            expected([2, 4]),
            'unmanaged tree generation uses the same subnet step'
        );
        assert.equal(f.rows().length, 6);
    } finally {
        f.store.close();
    }
}

async function testQp(directory, addressFamily) {
    const dbPath = path.join(directory, `qp-${addressFamily}.sqlite`);
    let f = fixture(dbPath, addressFamily);
    try {
        const config = {
            ipStep: 2,
            attributeRules: medNodes,
            nlriRules: [
                { type: 'dqpn', mode: 'increment', start: 0, step: 1, enabled: false },
                { type: 'bsid', mode: 'list', values: ['2001:db8::10', '2001:db8::11', '2001:db8::10'] }
            ]
        };
        await f.generate('qp', config);
        assert.equal(f.rows().length, 3);
        assert.deepEqual(f.store.listRouteGroups()[0].resultColumns, { rules: ['dqpn', 'bsid', 'med', 'med'] });
        assert.deepEqual(
            f.rows().map(route => route.dqpn),
            [0, 1, 2]
        );
        assert.equal(
            new Set(f.rows().map(route => route.attrId)).size,
            1,
            'BSID/DQPN must not enter the path attribute hash'
        );
        assert.equal(reached(f).length, 3);
        assert.equal(attrs(f, type.MP_REACH_NLRI).length, 2, 'different BSIDs split equal-attribute UPDATEs');
        assert.ok(attrs(f, type.MP_REACH_NLRI).every(attr => attr.value[3] === 16));
        assert.deepEqual(
            f.packets()[0].pathAttributes.map(attr => attr.typeCode),
            [4, 4, 14]
        );
        const before = f.store.getRouteGroupRoutes('qp');
        f.sent.length = 0;
        await assert.rejects(f.generate('conflict', config), /conflicts/);
        assert.deepEqual(f.store.getRouteGroupRoutes('qp'), before);
        assert.equal(f.sent.length, 0);
        assert.throws(
            () => f.generate('qp', { nlriRules: [{ type: 'dqpn', mode: 'increment', start: 0xffffff, step: 1 }] }),
            /最后|范围/
        );
        assert.deepEqual(f.store.getRouteGroupRoutes('qp'), before);
        const independent = { routeGrowthMode: undefined, ipStep: 0 };
        const assertRejectedSnapshot = async (overrides, error) => {
            const snapshot = f.store.getRouteGroupRoutes('qp');
            f.sent.length = 0;
            await assert.rejects(f.generate('qp', { ...independent, ...overrides }), error);
            assert.deepEqual(
                f.store.getRouteGroupRoutes('qp'),
                snapshot,
                'rejection must preserve the generated snapshot'
            );
            assert.equal(f.sent.length, 0, 'rejection must not withdraw or announce any NLRI');
        };
        await f.generate('qp', {
            ...independent,
            nlriRules: [{ type: 'dqpn', mode: 'increment', start: 10, step: 2 }]
        });
        assert.equal(
            new Set(f.rows().map(route => route.ip)).size,
            1,
            'zero IP step retains one prefix without a growth mode'
        );
        assert.deepEqual(
            f.rows().map(route => route.dqpn),
            [10, 12, 14]
        );
        await f.generate('qp', {
            ...independent,
            nlriRules: [{ type: 'dqpn', mode: 'list', values: [3, 7, 9] }]
        });
        assert.equal(new Set(f.rows().map(route => route.ip)).size, 1);
        assert.deepEqual(
            f.rows().map(route => route.dqpn),
            [3, 7, 9]
        );
        const randomConfig = { ...independent, nlriRules: [{ type: 'dqpn', mode: 'random', min: 0, max: 9 }] };
        await f.generate('qp', randomConfig);
        const samples = f.rows().map(route => route.dqpn);
        assert.equal(new Set(f.rows().map(route => route.ip)).size, 1);
        assert.equal(new Set(samples).size, 3, 'the three generated route identities are distinct');
        assert.ok(samples.every(dqpn => dqpn >= 0 && dqpn <= 9));
        await f.generate('qp', randomConfig);
        assert.deepEqual(
            f.rows().map(route => route.dqpn),
            samples,
            'regeneration retains the previewed DQPNs'
        );
        await assertRejectedSnapshot(
            { ipStep: 1.5, nlriRules: [{ type: 'dqpn', mode: 'fixed', value: 7 }] },
            /步长.*整数/
        );
        await assertRejectedSnapshot(
            { nlriRules: [{ type: 'dqpn', mode: 'fixed', value: 7 }] },
            /duplicate route key|NLRI 重复/
        );
        await assertRejectedSnapshot(
            { nlriRules: [{ type: 'dqpn', mode: 'list', values: [7, 8] }] },
            /duplicate route key|NLRI 重复/
        );
        await assertRejectedSnapshot({ nlriRules: [] }, /duplicate route key|NLRI 重复/);
        await f.generate('qp', {
            routeGrowthMode: undefined,
            ipStep: 2,
            nlriRules: [{ type: 'dqpn', mode: 'fixed', value: 7 }]
        });
        const steppedIps =
            addressFamily === family.IPV6_QP
                ? ['2001:db8:100::1', '2001:db8:100::3', '2001:db8:100::5']
                : ['10.100.0.1', '10.100.0.3', '10.100.0.5'];
        assert.deepEqual(
            f.rows().map(route => route.ip),
            steppedIps
        );
        assert.deepEqual(
            f.rows().map(route => route.dqpn),
            [7, 7, 7]
        );
        await f.generate('qp', {
            routeGrowthMode: undefined,
            ipStep: 2,
            nlriRules: [{ type: 'dqpn', mode: 'increment', start: 7, step: 1 }]
        });
        assert.deepEqual(
            f.rows().map(route => route.ip),
            steppedIps
        );
        assert.deepEqual(
            f.rows().map(route => route.dqpn),
            [7, 8, 9]
        );
        f.sent.length = 0;
        await f.generate('qp', {
            ...config,
            routeGrowthMode: 'ip',
            nlriRules: [{ type: 'dqpn', mode: 'increment', start: 7, step: 100 }]
        });
        assert.deepEqual(
            f.rows().map(route => route.dqpn),
            [7, 7, 7],
            'IP-only growth samples one DQPN index'
        );
        assert.ok(attrs(f, type.MP_REACH_NLRI).every(attr => attr.value[3] === 0));
        f.sent.length = 0;
        await f.generate('qp', {
            routeGrowthMode: 'dqpn',
            nlriRules: [{ type: 'dqpn', mode: 'list', values: [0, 1, 2] }]
        });
        assert.equal(new Set(f.rows().map(route => route.ip)).size, 1);
        assert.deepEqual(
            f.rows().map(route => route.dqpn),
            [0, 1, 2]
        );
        f.sent.length = 0;
        await f.generate('qp', { routeGrowthMode: 'ip', count: 2 });
        assert.deepEqual(
            f.rows().map(route => [route.dqpn, route.mpNextHop]),
            [
                [null, null],
                [null, null]
            ]
        );
        assert.ok(reached(f).every(route => route.dqpn === null));
        assert.ok(
            rawReached(f).every(raw => raw[1] === 2),
            'no DQPN node must omit its TLV, retaining the prefix TLV'
        );
        f.store.close();
        f = fixture(dbPath, addressFamily);
        assert.deepEqual(
            f.rows().map(route => [route.dqpn, route.mpNextHop]),
            [
                [null, null],
                [null, null]
            ]
        );
        f.peer.sendRoute();
        assert.equal(reached(f).length, 2);
        assert.ok(reached(f).every(route => route.dqpn === null));
        f.sent.length = 0;
        f.worker.getRouteDetail('null-detail', { addressFamily, route: f.rows()[0] });
        assert.equal(f.responses.at(-1).dqpn, null);
        assert.equal(f.responses.at(-1).mpNextHop, null);
        f.worker.deleteQpRoute('single', {
            addressFamily,
            prefix: f.rows()[0].ip,
            mask: f.rows()[0].mask,
            dqpn: null,
            startDqpn: null,
            count: 1
        });
        assert.equal(withdrawn(f).length, 1);
        assert.equal(withdrawn(f)[0].dqpn, null);
        assert.equal(f.store.listRouteGroups()[0].routeCount, 1);
        f.sent.length = 0;
        await f.worker.withdrawRouteGroup('snapshot', { groupId: 'qp', count: 999, prefix: 'bad-draft' });
        assert.equal(f.rows().length, 0);
        assert.equal(withdrawn(f).length, 1);
        f.sent.length = 0;
        await f.generate('auto', { count: 1, nlriRules: [{ type: 'bsid', mode: 'auto' }] });
        assert.equal(
            attrs(f, type.MP_REACH_NLRI)[0].value.subarray(4, 20).toString('hex'),
            '00000000000000000000ffffc00002fe'
        );
        await f.worker.withdrawRouteGroup('clear', { groupId: 'auto' });
        f.sent.length = 0;
        await f.generate('large', {
            count: 2101,
            nlriRules: [
                { type: 'dqpn', mode: 'increment', start: 1, step: 1 },
                { type: 'bsid', mode: 'fixed', value: '2001:db8::1' }
            ]
        });
        assert.equal(reached(f).length, 2101, 'managed QP paging must cross the 2000-route boundary without loss');
        assert.equal(new Set(reached(f).map(route => `${route.prefix}|${route.dqpn}`)).size, 2101);
        assert.ok(f.sent.every(buffer => buffer.length <= 4096));
        f.sent.length = 0;
        await f.worker.withdrawRouteGroup('large-withdraw', { groupId: 'large' });
        assert.equal(withdrawn(f).length, 2101);
    } finally {
        f.store.close();
    }
}

async function testIpv6(directory) {
    const dbPath = path.join(directory, 'ipv6.sqlite');
    let f = fixture(dbPath, family.IPV6_UNC);
    try {
        const config = {
            count: 6,
            nlriRules: [
                { type: 'addPath', count: 3 },
                { type: 'mpNextHop', mode: 'auto' }
            ],
            attributeRules: [{ type: 'asPath', value: '65011' }, ...medNodes, { type: 'srv6', value: '2001:db8:6::1' }]
        };
        await f.generate('ipv6', config);
        assert.equal(reached(f).length, 6);
        assert.deepEqual(
            f.rows().map(route => route.pathId),
            [0, 1, 2, 0, 1, 2]
        );
        assert.deepEqual(
            f.packets()[0].pathAttributes.map(attr => attr.typeCode),
            [2, 4, 4, 40, 14]
        );
        assert.equal(
            f.instance.getRouteAttr(f.rows()[0]).srv6EndpointBehavior,
            18,
            'IPv6 API omissions use the metadata family endpoint default'
        );
        assert.equal(attrs(f, type.MP_REACH_NLRI)[0].mpReach.afi, 2);
        assert.ok(attrs(f, type.MP_REACH_NLRI).every(attr => attr.value[3] === 16));
        f.sent.length = 0;
        await f.generate('ipv6', {
            ...config,
            nlriRules: [
                { type: 'addPath', count: 3 },
                { type: 'mpNextHop', mode: 'fixed', value: '2001:db8::99' }
            ],
            attributeRules: [{ type: 'med', value: 99 }]
        });
        assert.equal(withdrawn(f).length, 0, 'IPv6 next-hop and attribute changes must update existing prefix paths');
        assert.equal(reached(f).length, 6);
        assert.ok(attrs(f, type.MP_REACH_NLRI).every(attr => attr.mpReach.nextHop === '2001:db8::99'));
        assert.ok(attrs(f, type.MED).every(attr => attr.med === 99));
        f.sent.length = 0;
        const before = f.store.getRouteGroupRoutes('ipv6');
        await assert.rejects(
            f.generate('other', { ...config, nlriRules: [{ type: 'addPath', count: 1 }] }),
            /conflicts/
        );
        assert.deepEqual(f.store.getRouteGroupRoutes('ipv6'), before);
        assert.equal(f.sent.length, 0);
        f.store.close();
        f = fixture(dbPath, family.IPV6_UNC);
        f.peer.sendRoute();
        assert.equal(reached(f).length, 6);
        f.sent.length = 0;
        await f.generate('ipv6', { count: 1, prefix: '2001:db8:101::1' });
        assert.equal(withdrawn(f).length, 6);
        assert.equal(reached(f).length, 1);
        assert.equal(attrs(f, type.MP_REACH_NLRI)[0].value[3], 0);
        f.sent.length = 0;
        await f.worker.withdrawRouteGroup('draft', { groupId: 'ipv6', prefix: '2001:db8:ffff::1' });
        assert.equal(withdrawn(f)[0].prefix, '2001:db8:101::1');
    } finally {
        f.store.close();
    }
}

async function testMvpn(directory, addressFamily) {
    const dbPath = path.join(directory, `mvpn-${addressFamily}.sqlite`);
    let f = fixture(dbPath, addressFamily);
    const ipv6 = addressFamily === family.IPV6_MVPN;
    const sourceIp = ipv6 ? '2001:db8:abcd::10' : '192.0.2.10';
    const groupIp = ipv6 ? 'ff3e:40:2001:db8::1' : '239.1.1.1';
    const originatingRouterIp = ipv6 ? '2001:db8:beef::20' : '192.0.2.20';
    const leafRouteKey = '020c00000064000000010000ffff';
    const addressHex = ip => Buffer.from(ipaddr.parse(ip).toByteArray()).toString('hex');
    const prefixLength = ipv6 ? '80' : '20';
    const sourceGroup = `${prefixLength}${addressHex(sourceIp)}${prefixLength}${addressHex(groupIp)}`;
    const rd = '0000006400000001';
    const bodies = {
        1: rd + addressHex(originatingRouterIp),
        2: rd + '00000000',
        3: rd + sourceGroup + addressHex(originatingRouterIp),
        4: leafRouteKey + addressHex(originatingRouterIp),
        5: rd + sourceGroup,
        6: rd + '00000000' + sourceGroup,
        7: rd + '00000000' + sourceGroup
    };
    try {
        for (let routeType = 1; routeType <= 7; routeType += 1) {
            f.sent.length = 0;
            const config = {
                routeType,
                rd: '100:1',
                sourceAs: 0,
                sourceIp,
                groupIp,
                originatingRouterIp,
                leafRouteKey,
                attributeRules: [{ type: 'extendedCommunities', value: 'rt:1:1' }, ...medNodes]
            };
            await f.generate('mvpn', config);
            assert.deepEqual(f.store.listRouteGroups()[0].resultColumns, {
                routeType,
                rules: ['extendedCommunities', 'med', 'med']
            });
            assert.equal(f.rows().length, 3, `MVPN Type ${routeType} Count must generate distinct NLRIs`);
            assert.equal(reached(f).length, 3);
            assert.deepEqual(
                f
                    .packets()
                    .at(-1)
                    .pathAttributes.map(attr => attr.typeCode),
                [16, 4, 4, 14]
            );
            assert.ok(attrs(f, type.MP_REACH_NLRI).every(attr => attr.value[3] === 0));
            assert.equal(attrs(f, type.PMSI_TUNNEL).length, 0);
            assert.equal(attrs(f, type.PREFIX_SID).length, 0);
            const body = reached(f)[0].rawNlri;
            assert.equal(body, bodies[routeType], `MVPN type ${routeType}, address family ${addressFamily}`);
            assert.ok(
                attrs(f, type.MP_REACH_NLRI).every(
                    attr => attr.mpReach.afi === (ipv6 ? 2 : 1) && attr.mpReach.safi === 5
                )
            );
            if (routeType === 2) {
                assert.deepEqual(
                    f.rows().map(route => route.sourceAs),
                    [0, 1, 2]
                );
                assert.equal(body.slice(16), '00000000', 'explicit Source AS zero must not use the session AS');
            }
            if (routeType === 4) {
                const storedLeaf = f.rows()[0];
                f.worker.getRouteDetail('leaf-detail', { addressFamily, route: storedLeaf });
                assert.equal(f.responses.at(-1).leafRouteKey, leafRouteKey);
                f.store.close();
                f = fixture(dbPath, addressFamily);
                assert.equal(f.rows()[0].leafRouteKey, leafRouteKey);
                f.peer.sendRoute();
                assert.equal(reached(f)[0].rawNlri, body);
                f.sent.length = 0;
                f.worker.deleteMvpnRoutes('leaf-single', {
                    addressFamily,
                    routeType: 4,
                    leafRouteKey,
                    originatingRouterIp,
                    count: 1
                });
                assert.equal(withdrawn(f)[0].rawNlri, body);
                assert.equal(f.rows().length, 2);
                assert.equal(f.store.listRouteGroups()[0].routeCount, 2);
            }
            const before = f.store.getRouteGroupRoutes('mvpn');
            f.sent.length = 0;
            await assert.rejects(f.generate('collision', config), /conflicts/);
            assert.deepEqual(f.store.getRouteGroupRoutes('mvpn'), before);
            assert.equal(f.sent.length, 0);
            await assert.rejects(
                f.generate('mvpn', {
                    routes: [
                        { ...config, sourceAs: 99, originatingRouterIp },
                        { ...config, sourceAs: 'invalid', sourceIp: 'invalid', originatingRouterIp: 'invalid' }
                    ]
                }),
                /IPv4|IPv6|invalid|Source AS/i
            );
            assert.deepEqual(f.store.getRouteGroupRoutes('mvpn'), before);
            assert.equal(f.sent.length, 0);
            const remainingBody = f.peer.buildMvpnNlri(f.rows()[0]).subarray(2).toString('hex');
            await f.worker.withdrawRouteGroup('snapshot', { groupId: 'mvpn', routeType: 99, groupIp: 'invalid-draft' });
            assert.equal(withdrawn(f).length, routeType === 4 ? 2 : 3);
            assert.equal(withdrawn(f)[0].rawNlri, remainingBody);
            assert.equal(f.rows().length, 0);
        }
        f.sent.length = 0;
        const nextHops = ipv6 ? ['2001:db8::200', '2001:db8::201'] : ['192.0.2.200', '192.0.2.201'];
        await f.generate('explicit-pmsi', {
            routeType: 1,
            count: 3,
            rd: '100:1',
            originatingRouterIp,
            attributeRules: [{ type: 'custom', typeCode: 22, flags: 192, value: '0006000100c0000201' }],
            nlriRules: [{ type: 'mpNextHop', mode: 'list', values: [...nextHops, nextHops[0]] }]
        });
        assert.equal(attrs(f, type.PMSI_TUNNEL).length, 2, 'PMSI is emitted only when explicitly configured');
        assert.equal(reached(f).length, 3);
        assert.equal(attrs(f, type.MP_REACH_NLRI).length, 2, 'MVPN MP Next Hop lists split equal-attribute UPDATEs');
        const reach = attrs(f, type.MP_REACH_NLRI)[0].value;
        assert.equal(reach.subarray(4, 4 + reach[3]).toString('hex'), addressHex(nextHops[0]));
    } finally {
        f.store.close();
    }
}

async function main() {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'netnexus-family-trees-'));
    try {
        await testCommonTunnelAttributes(directory);
        for (const mode of ['fixed', 'increment', 'random', 'list']) {
            const context = buildAttributeRuleContext(
                {
                    addressFamily: family.IPV4_QP,
                    count: 2,
                    nlriRules: [
                        {
                            type: 'dqpn',
                            mode,
                            value: 0xffffff,
                            start: 0,
                            step: 1,
                            min: 0,
                            max: 0xffffff,
                            values: [0, 0xffffff]
                        }
                    ]
                },
                () => 0.999999999
            );
            const value = getGeneratedAttributeValues(context, 1).dqpn;
            assert.ok(value >= 0 && value <= 0xffffff);
        }
        const fixedSample = buildAttributeRuleContext({
            addressFamily: family.IPV4_QP,
            count: 3,
            routeGrowthMode: 'ip',
            nlriRules: [{ type: 'dqpn', mode: 'random', min: 0, max: 0xffffff }]
        });
        const samples = [0, 1, 2].map(index => getGeneratedAttributeValues(fixedSample, index).dqpn);
        assert.equal(new Set(samples).size, 1, 'IP-only growth retains the same indexed random DQPN');
        assert.ok(samples[0] >= 0 && samples[0] <= 0xffffff);
        for (const addressFamily of [family.IPV4_UNC, family.IPV4_LABEL_UNICAST, family.IPV6_UNC])
            await testPrefixStep(directory, addressFamily);
        await testMulticast(directory);
        await testIpv6(directory);
        await testQp(directory, family.IPV4_QP);
        await testQp(directory, family.IPV6_QP);
        await testMvpn(directory, family.IPV4_MVPN);
        await testMvpn(directory, family.IPV6_MVPN);
        console.log(
            'IPv6, multicast, MDT, QP, and MVPN tree generation, ordered wire attributes, node absence, atomic snapshots, ownership, SQLite replay, paging, and actual NLRI withdrawals passed'
        );
    } finally {
        fs.rmSync(directory, { recursive: true, force: true });
    }
}
main().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
