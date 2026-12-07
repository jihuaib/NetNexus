const assert = require('node:assert/strict');
process.env.NODE_ENV = 'test';
const WorkerMessageHandler = require('../../electron/worker/core/workerMessageHandler');
WorkerMessageHandler.prototype.init = function () {};
const BgpWorker = require('../../electron/worker/bgp/bgpWorker');
const BgpInstance = require('../../electron/worker/bgp/bgpInstance');
const BgpSession = require('../../electron/worker/bgp/bgpSession');
const BgpRouteSqliteStore = require('../../electron/worker/bgp/bgpRouteSqliteStore');
const BgpConst = require('../../electron/const/bgpConst');
const { parseBgpPacket } = require('../../electron/utils/bgp/bgpPacketParser');

async function exercise(localIp, remoteSafi, localMp = true, peerAs = 65001, afi = 2, remoteAfi = afi) {
    const addressFamily = afi === 1 ? BgpConst.BGP_ADDR_FAMILY.IPV4_SR_POLICY : BgpConst.BGP_ADDR_FAMILY.IPV6_SR_POLICY;
    const worker = new BgpWorker();
    const generate = (afi === 1 ? worker.generateIpv4SrPolicyRoutes : worker.generateIpv6SrPolicyRoutes).bind(worker);
    const store = new BgpRouteSqliteStore();
    const responses = new Map();
    worker.messageHandler.sendSuccessResponse = (id, data) => responses.set(id, data);
    worker.messageHandler.sendErrorResponse = (_id, error) => {
        throw new Error(error);
    };
    worker.messageHandler.sendEvent = () => {};
    worker.routeStore = store;
    worker.bgpConfigData = { localAs: 65000, routerId: '192.0.2.1' };
    const instance = new BgpInstance(0, afi, 73, store);
    worker.bgpInstanceMap.set(instance.instanceKey, instance);
    const caps = localMp ? [1] : [];
    const ipv6 = localIp.includes(':');
    const peerIp = ipv6 ? '2001:db8::2' : '192.0.2.2';
    if (ipv6)
        worker.configIpv6Peer('config', {
            peerIpv6: peerIp,
            peerIpv6As: peerAs,
            holdTimeIpv6: 0,
            addressFamilyIpv6: [addressFamily],
            openCapIpv6: caps
        });
    else
        worker.configIpv4Peer('config', {
            peerIp,
            peerAs,
            holdTime: 0,
            addressFamily: [addressFamily],
            openCap: caps
        });
    const session = worker.bgpSessionMap.get(BgpSession.makeKey(0, peerIp));
    const sent = [];
    const updates = () => sent.filter(packet => packet.type === 2);
    const attrs = typeCode =>
        updates().flatMap(packet => packet.pathAttributes.filter(attr => attr.typeCode === typeCode));
    const config = {
        addressFamily,
        groupId: 'sr',
        distinguisher: 4,
        color: 42,
        endpoint: afi === 1 ? '198.51.100.1' : '2001:db8:10::1',
        segments: ['2001:db8:20::1', '2001:db8:20::2'],
        preference: 100,
        weight: 9,
        bindingSid: '2001:db8:30::1',
        count: 2,
        attributeRules: [
            { type: 'origin', value: 0 },
            { type: 'asPath', value: '' },
            { type: 'communities', value: ['1:2'] }
        ],
        nlriRules: [{ type: 'mpNextHop', mode: 'auto' }]
    };
    try {
        await generate('generate', config);
        assert.equal(responses.get('generate').added, 2);
        await assert.rejects(
            generate('oversize', {
                ...config,
                segments: Array(210).fill('2001:db8::1')
            }),
            /4096/
        );
        assert.deepEqual(
            store.getRouteGroupRoutes('sr').map(r => r.distinguisher),
            [4, 5]
        );
        session.tcpConnectSuccess({
            localAddress: localIp,
            write(bytes) {
                const packet = parseBgpPacket(bytes);
                assert.ok(packet.valid, packet.error);
                sent.push(packet);
                return true;
            }
        });
        const localOpen = sent[0];
        assert.equal(
            localOpen.capabilities.some(cap => cap.afi === afi && cap.safi === 73),
            localMp
        );
        assert.equal(
            localOpen.capabilities.some(cap => cap.safi === 73 && cap.afi !== afi),
            false
        );
        const header = Buffer.alloc(16, 0xff);
        session.recvMsg(
            Buffer.concat([
                header,
                Buffer.from([
                    0,
                    37,
                    1,
                    4,
                    peerAs >> 8,
                    peerAs & 255,
                    0,
                    0,
                    192,
                    0,
                    2,
                    2,
                    8,
                    2,
                    6,
                    1,
                    4,
                    0,
                    remoteAfi,
                    0,
                    remoteSafi
                ]),
                header,
                Buffer.from([0, 19, 4])
            ])
        );
        worker.getPeerInfo('peers');
        const negotiated = localMp && remoteAfi === afi && remoteSafi === 73;
        assert.equal(responses.get('peers')[addressFamily][0].peerState, negotiated ? 'Established' : 'No Neg');
        worker.getRouteDetail('detail', {
            addressFamily,
            route: { ...config, endpoint: afi === 1 ? config.endpoint : '2001:0db8:0010::1' }
        });
        const detail = responses.get('detail');
        for (const field of ['endpoint', 'color', 'distinguisher', 'segments', 'weight', 'preference', 'bindingSid'])
            assert.deepEqual(detail[field], config[field]);
        if (negotiated) {
            const reach = attrs(14)[0].mpReach;
            assert.equal(reach.afi, afi);
            assert.equal(reach.nextHop, localIp);
            assert.ok(reach.nlri.every(route => route.nlriBits === (afi === 1 ? 96 : 192)));
            assert.equal(reach.nextHopLength, ipv6 ? 16 : 4);
            assert.deepEqual(
                reach.nlri.map(r => r.distinguisher),
                [4, 5]
            );
            assert.equal(attrs(5).length, peerAs === 65000 ? 1 : 0);
            assert.equal(attrs(8).length, 1);
            assert.deepEqual(detail.communities, ['1:2', '65535:65282']);
            assert.equal(attrs(23).length, 1);
        }
        sent.length = 0;
        await generate('update', {
            ...config,
            preference: 75,
            segmentType: 'mpls',
            segments: [16000, 16001],
            bindingSid: 16002,
            attributeRules: [...config.attributeRules, { type: 'extendedCommunities', value: ['rt:192.0.2.2:0'] }]
        });
        assert.equal(responses.get('update').updated, 2);
        assert.equal(attrs(15).length, 0);
        assert.equal(attrs(14).length, negotiated ? 1 : 0);
        if (negotiated) {
            const { subTlvs } = attrs(23)[0].tunnelEncapsulation.tlvs[0];
            assert.equal(subTlvs.find(tlv => tlv.type === 13).value, 16002);
            const list = subTlvs.find(tlv => tlv.type === 128);
            assert.deepEqual(
                list.subTlvs.filter(tlv => tlv.type === 1).map(tlv => tlv.value),
                [16000, 16001]
            );
        }
        worker.getRoutes('routes', { addressFamily });
        assert.deepEqual(
            responses.get('routes').list.map(r => r.preference),
            [75, 75]
        );
        assert.deepEqual(responses.get('routes').list[0].communities, ['1:2']);
        await worker.withdrawRouteGroup('withdraw', { groupId: 'sr' });
        assert.equal(instance.routeMap.size, 0);
        if (negotiated) {
            const withdrawn = attrs(15)[0].mpUnreach.withdrawnRoutes;
            assert.deepEqual(
                withdrawn.map(r => [r.distinguisher, r.color, r.endpoint]),
                [
                    [4, 42, config.endpoint],
                    [5, 42, config.endpoint]
                ]
            );
        } else assert.equal(updates().length, 0);
        const single = {
            ...config,
            count: 1,
            attributeRules: [
                { type: 'origin', value: 0 },
                { type: 'custom', value: 'c0080400010003' },
                { type: 'med', value: 24 },
                { type: 'communities', value: ['1:2'] },
                { type: 'asPath', value: '' }
            ]
        };
        sent.length = 0;
        delete single.groupId;
        await generate('single', single);
        if (negotiated) {
            assert.deepEqual(
                attrs(8)[0].communities.map(c => c.formatted),
                ['1:3', '1:2', '65535:65282']
            );
            assert.deepEqual(
                updates()[0]
                    .pathAttributes.slice(0, 4)
                    .map(a => a.typeCode),
                [1, 8, 4, 2]
            );
        }
        assert.throws(
            () =>
                generate('duplicate-tunnel', {
                    ...single,
                    attributeRules: [{ type: 'custom', typeCode: 23, value: '000f0000' }]
                }),
            /23/
        );
        worker.deleteRoute('delete', { addressFamily, distinguisher: 4, color: 42, endpoint: config.endpoint });
        assert.equal(responses.get('delete').deleted, 1);

        const gridPrefix = afi === 1 ? '198.51.100.' : '2001:db8::';
        const grid = {
            ...single,
            color: 100,
            endpoint: `${gridPrefix}1`,
            count: 6,
            srPolicyPatterns: {
                distinguisher: { mode: 'fixed' },
                color: { mode: 'increment', step: '100', repeat: 3 },
                endpoint: { mode: 'increment', cycle: 3 }
            }
        };
        const gridKeys = [100, 200].flatMap(color => [1, 2, 3].map(n => [4, color, `${gridPrefix}${n}`]));
        const announcedKeys = () =>
            attrs(14)
                .flatMap(attr => attr.mpReach.nlri)
                .map(r => [r.distinguisher, r.color, r.endpoint]);
        sent.length = 0;
        await generate('grid', grid);
        assert.equal(responses.get('grid').added, 6);
        assert.deepEqual(announcedKeys(), negotiated ? gridKeys : []);
        sent.length = 0;
        instance.sendRoute();
        assert.deepEqual(announcedKeys().sort(), negotiated ? gridKeys.slice().sort() : []);
        sent.length = 0;
        worker.deleteRoute('grid-delete', grid);
        assert.equal(responses.get('grid-delete').deleted, 6);
        assert.equal(instance.routeMap.size, 0);
        const withdrawals = attrs(15).flatMap(attr => attr.mpUnreach.withdrawnRoutes);
        assert.deepEqual(
            withdrawals.map(r => [r.distinguisher, r.color, r.endpoint]),
            negotiated ? gridKeys : []
        );
    } finally {
        session.clearHoldTimer();
        store.close();
    }
}
(async () => {
    await exercise('2001:db8::1', 73);
    await exercise('192.0.2.1', 73, true, 65000);
    await exercise('192.0.2.1', 1);
    await exercise('2001:db8::1', 73, false);
    await exercise('192.0.2.1', 73, true, 65001, 1);
    await exercise('2001:db8::1', 73, true, 65000, 1);
    await exercise('192.0.2.1', 73, true, 65001, 1, 2);
    await exercise('192.0.2.1', 73, true, 65001, 2, 1);
    console.log('IPv4/IPv6 SR Policy session, group lifecycle and storage tests passed');
})().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
