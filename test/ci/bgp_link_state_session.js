const assert = require('node:assert/strict');
process.env.NODE_ENV = 'test';
const WorkerMessageHandler = require('../../electron/worker/core/workerMessageHandler');
WorkerMessageHandler.prototype.init = function () {};
const BgpWorker = require('../../electron/worker/bgp/bgpWorker');
const BgpInstance = require('../../electron/worker/bgp/bgpInstance');
const BgpSession = require('../../electron/worker/bgp/bgpSession');
const BgpRouteSqliteStore = require('../../electron/worker/bgp/bgpRouteSqliteStore');
const { BGP_ADDR_FAMILY } = require('../../electron/const/bgpConst');
const { parseBgpPacket, getBgpPacketSummary } = require('../../electron/utils/bgp/bgpPacketParser');
const { parseBgpPacket: parseTree } = require('../../electron/pktParser/bgpPacketParser');
const { encodeBgpLsAttribute } = require('../../electron/utils/bgp/bgpLsAttribute');

const families = [BGP_ADDR_FAMILY.LINK_STATE, BGP_ADDR_FAMILY.LINK_STATE_VPN];
const safis = [71, 72];

function message(type, body = []) {
    const header = Buffer.alloc(19, 0xff);
    header.writeUInt16BE(19 + body.length, 16);
    header[18] = type;
    return Buffer.concat([header, Buffer.from(body)]);
}

function findNode(node, name) {
    if (node.name === name) return node;
    for (const child of node.children) {
        const value = findNode(child, name);
        if (value) return value;
    }
}

function checkTree(buffer) {
    const root = { children: [] };
    assert.equal(parseTree(buffer, root).valid, true);
    assert.equal(findNode(root, 'Protocol-ID').value, '3 (OSPFv2)');
    assert.equal(findNode(root, 'TLV 515 (IGP Router ID)').value, '10.0.0.1');
    const name = findNode(root, 'TLV 1026 (Node Name)');
    assert.equal(name.value, 'edge');
    assert.equal(buffer.subarray(name.offset, name.offset + name.length).toString('hex'), '0402000465646765');
    const malformed = Buffer.from(buffer);
    malformed.writeUInt16BE(5, name.offset + 2);
    const parsed = parseBgpPacket(malformed);
    assert.ok(parsed.valid, parsed.error);
    assert.ok(parsed.pathAttributes.some(attr => attr.mpReach?.nlri.length));
    assert.ok(!parsed.pathAttributes.some(attr => attr.typeCode === 29));
    assert.match(getBgpPacketSummary(parsed), /Discarded BGP-LS Attribute/);
}

async function exercise(ipv6, remoteSafis, localMp = true) {
    const localIp = ipv6 ? '2001:db8::1' : '192.0.2.1';
    const peerIp = ipv6 ? '2001:db8::2' : '192.0.2.2';
    const worker = new BgpWorker();
    const responses = new Map();
    const sent = [];
    const updates = () => sent.filter(packet => packet.type === 2);
    const attributes = code =>
        updates().flatMap(packet => packet.pathAttributes.filter(attr => attr.typeCode === code));
    worker.messageHandler.sendSuccessResponse = (id, data) => responses.set(id, data);
    worker.messageHandler.sendErrorResponse = (_id, error) => {
        throw new Error(error);
    };
    worker.messageHandler.sendEvent = () => {};
    worker.bgpConfigData = { localAs: 65000, routerId: '192.0.2.1' };
    worker.routeStore = new BgpRouteSqliteStore();
    for (const safi of safis) {
        const instance = new BgpInstance(0, 16388, safi, worker.routeStore);
        worker.bgpInstanceMap.set(instance.instanceKey, instance);
    }
    const caps = localMp ? [1, 2] : [2];
    if (ipv6) {
        worker.configIpv6Peer('config', {
            peerIpv6: peerIp,
            peerIpv6As: 65001,
            holdTimeIpv6: 0,
            addressFamilyIpv6: families,
            openCapIpv6: caps
        });
    } else {
        worker.configIpv4Peer('config', { peerIp, peerAs: 65001, holdTime: 0, addressFamily: families, openCap: caps });
    }
    const session = worker.bgpSessionMap.get(BgpSession.makeKey(0, peerIp));
    const configs = families.map((addressFamily, i) => ({
        addressFamily,
        groupId: 'ls-' + safis[i],
        ...(i ? { rd: '65000:99' } : {}),
        routeType: 1,
        protocolId: 3,
        routerId: '10.0.0.1',
        asn: 65000,
        nodeName: 'edge',
        count: 110
    }));
    try {
        for (const config of configs) await worker.generateLinkStateRoutes('create', config);
        session.tcpConnectSuccess({
            localAddress: localIp,
            write(buffer) {
                const packet = parseBgpPacket(buffer);
                assert.ok(packet.valid, packet.error);
                assert.ok(buffer.length <= 4096);
                sent.push({ ...packet, buffer });
                return true;
            }
        });
        assert.deepEqual(
            sent[0].capabilities.filter(cap => cap.code === 1).map(cap => [cap.afi, cap.safi]),
            localMp
                ? [
                      [16388, 71],
                      [16388, 72]
                  ]
                : []
        );
        // Independent MP OPEN capabilities followed by KEEPALIVE in the same read.
        const params = remoteSafis.flatMap(safi => [2, 6, 1, 4, 0x40, 4, 0, safi]);
        session.recvMsg(
            Buffer.concat([message(1, [4, 0xfd, 0xe9, 0, 0, 192, 0, 2, 2, params.length, ...params]), message(4)])
        );
        worker.getPeerInfo('peers');
        for (const [index, config] of configs.entries()) {
            const safi = safis[index];
            const negotiated = localMp && remoteSafis.includes(safi);
            const peer = responses.get('peers')[config.addressFamily][0];
            assert.equal(peer.peerState, negotiated ? 'Established' : 'No Neg');
            const reaches = attributes(14).filter(attr => attr.mpReach.safi === safi);
            assert.equal(reaches.length > 1, negotiated);
            const routes = reaches.flatMap(attr => attr.mpReach.nlri);
            assert.equal(routes.length, negotiated ? config.count : 0);
            if (!negotiated) continue;
            assert.equal(new Set(routes.map(route => route.rawNlri)).size, config.count);
            for (const { mpReach, value } of reaches) {
                assert.equal(mpReach.afi, 16388);
                assert.equal(mpReach.nextHop, localIp);
                assert.equal(mpReach.nextHopLength, (ipv6 ? 16 : 4) + (index ? 8 : 0));
                if (index) {
                    // RFC 9552 Figure 6: the zero next-hop RD and configured NLRI RD are distinct.
                    assert.deepEqual(value.subarray(4, 12), Buffer.alloc(8));
                    const start = 5 + value[3];
                    assert.equal(value.readUInt16BE(start), 1);
                    assert.equal(value.readUInt16BE(start + 2), 8 + 9 + 4 + 3 * 8);
                    assert.equal(value.subarray(start + 4, start + 13).toString('hex'), '0000fde80000006303');
                    assert.equal(value.readUInt16BE(start + 21), 256);
                }
                assert.equal(mpReach.nlri[0].rd, config.rd ?? null);
            }
            worker.getRouteDetail('detail', { addressFamily: config.addressFamily, route: routes[0] });
            const detail = responses.get('detail');
            assert.equal(detail.rawNlri, routes[0].rawNlri);
            assert.equal(detail.bgpLs[0].display, 'edge');
            assert.deepEqual(detail.descriptors, routes[0].descriptors);
            assert.equal(detail.attrRefCount, config.count);
        }
        if (!localMp) {
            assert.equal(updates().length, 0);
            return;
        }
        for (const packet of updates()) {
            const ls = packet.pathAttributes.filter(attr => attr.typeCode === 29);
            assert.equal(ls.length, 1);
            assert.equal(ls[0].flags, 0x80);
            assert.equal(ls[0].value.toString('hex'), '0402000465646765');
            assert.ok(getBgpPacketSummary(packet).includes('Node Name=edge'));
        }
        checkTree(updates()[0].buffer);
        sent.length = 0;
        session.recvMsg(message(5, [0x40, 4, 0, 72]));
        const original = attributes(14).flatMap(attr => attr.mpReach.nlri.map(route => route.rawNlri));
        assert.equal(original.length, configs[1].count);
        assert.ok(attributes(14).every(attr => attr.mpReach.safi === 72));
        sent.length = 0;
        await worker.generateLinkStateRoutes('edit', { ...configs[1], nodeName: 'x'.repeat(255) });
        assert.equal(responses.get('edit').updated, original.length);
        assert.equal(attributes(15).length, 0, 'changing an attribute preserves NLRI identity');
        assert.equal(attributes(29)[0].flags, 0x90);
        assert.equal(attributes(29)[0].bgpLs[0].display, 'x'.repeat(255));
        sent.length = 0;
        await worker.withdrawRouteGroup('withdraw', { groupId: configs[1].groupId });
        assert.equal(attributes(29).length, 0);
        assert.ok(attributes(15).every(attr => attr.mpUnreach.safi === 72));
        assert.deepEqual(
            attributes(15).flatMap(attr => attr.mpUnreach.withdrawnRoutes.map(route => route.rawNlri)),
            original
        );
    } finally {
        session.clearSession();
        worker.routeStore.close();
    }
}

function checkAttributes() {
    const update = bytes => message(2, [0, 0, 0, bytes.length + 3, 0x80, 29, bytes.length, ...bytes]);
    const payload = Buffer.from('044700030102030483000400000007fefe0001ff', 'hex');
    const parsed = parseBgpPacket(update(payload));
    assert.ok(parsed.valid, parsed.error);
    const entries = parsed.pathAttributes[0].bgpLs;
    assert.deepEqual(
        entries.map(tlv => tlv.display),
        ['66051', '7', '0xff']
    );
    assert.deepEqual(encodeBgpLsAttribute(entries), payload);
    assert.throws(() => encodeBgpLsAttribute([{ type: 1026, value: 'abc' }]), /BGP-LS TLV/);
    for (const bytes of [
        [4, 2, 0],
        [4, 2, 0, 2, 65]
    ]) {
        const packet = update(bytes);
        const result = parseBgpPacket(packet);
        assert.equal(result.valid, true, result.error);
        assert.equal(result.pathAttributes.length, 0);
        assert.match(result.warnings[0], /Discarded BGP-LS Attribute/);
        const root = { children: [] };
        parseTree(packet, root);
        assert.ok(findNode(root, 'Malformed BGP-LS TLV'));
    }
}

(async () => {
    checkAttributes();
    await exercise(false, [71, 72]);
    await exercise(true, [72]);
    await exercise(false, [71, 72], false);
    console.log('BGP-LS and BGP-LS VPN session, packet, refresh and withdrawal tests passed');
})().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
