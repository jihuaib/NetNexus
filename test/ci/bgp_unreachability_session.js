const assert = require('node:assert/strict');
process.env.NODE_ENV = 'test';
const WorkerMessageHandler = require('../../electron/worker/core/workerMessageHandler');
WorkerMessageHandler.prototype.init = function () {};
const BgpWorker = require('../../electron/worker/bgp/bgpWorker');
const BgpInstance = require('../../electron/worker/bgp/bgpInstance');
const BgpSession = require('../../electron/worker/bgp/bgpSession');
const Store = require('../../electron/worker/bgp/bgpRouteSqliteStore');
const { BGP_ADDR_FAMILY: AF, BGP_OPEN_CAP_CODE: CAP } = require('../../electron/const/bgpConst');
const { parseBgpPacket, getBgpPacketSummary } = require('../../electron/utils/bgp/bgpPacketParser');
const { parseBgpPacket: parseTree } = require('../../electron/pktParser/bgpPacketParser');

const v4 = AF.IPV4_UNREACHABILITY;
const v6 = AF.IPV6_UNREACHABILITY;
const enhanced = CAP.ENHANCED_UNREACHABILITY;
const worker = new BgpWorker();
const responses = new Map();
worker.messageHandler.sendSuccessResponse = (id, data) => responses.set(id, data);
worker.messageHandler.sendErrorResponse = (_, error) => {
    throw new Error(error);
};
worker.messageHandler.sendEvent = () => {};
worker.bgpConfigData = { localAs: 65000, routerId: '192.0.2.1' };
worker.routeStore = new Store();
for (const [afi, safi] of [
    [1, 1],
    [1, 81],
    [2, 81]
]) {
    const instance = new BgpInstance(0, afi, safi, worker.routeStore);
    worker.bgpInstanceMap.set(instance.instanceKey, instance);
}

function message(type, body = []) {
    const header = Buffer.alloc(19, 0xff);
    header.writeUInt16BE(19 + body.length, 16);
    header[18] = type;
    return Buffer.concat([header, Buffer.from(body)]);
}

function connect(id, { capability, remote = 0, v4Only = false, ipv6 = false } = {}) {
    const peerIp = ipv6 ? `2001:db8::${id}` : `192.0.2.${id}`;
    const config = {
        unreachabilityCapability: capability,
        // A stale ADD-PATH setting must have no effect on SAFI 81.
        addressFamilyConfig: { [v4]: { sendAddPath: true } }
    };
    if (ipv6) {
        worker.configIpv6Peer('peer', {
            ...config,
            peerIpv6: peerIp,
            peerIpv6As: 65001,
            holdTimeIpv6: 0,
            addressFamilyIpv6: [v4, v6],
            openCapIpv6: [1, 2, 69]
        });
    } else {
        worker.configIpv4Peer('peer', {
            ...config,
            peerIp,
            peerAs: 65001,
            holdTime: 0,
            addressFamily: [v4, v6],
            openCap: [1, 2, 69]
        });
    }
    const session = worker.bgpSessionMap.get(BgpSession.makeKey(0, peerIp));
    const sent = [];
    const socket = {
        localAddress: ipv6 ? '2001:db8::1' : '192.0.2.1',
        destroy() {
            this.destroyed = true;
        },
        write(buffer) {
            const packet = parseBgpPacket(buffer, session.getAddPathSendParseContext());
            assert.ok(packet.valid, packet.error);
            assert.ok(buffer.length <= 4096);
            sent.push({ ...packet, buffer });
            return true;
        }
    };
    session.tcpConnectSuccess(socket);
    const open = sent[0];
    const code = capability?.code ?? enhanced;
    const aggregation = capability?.aggregation ?? false;
    const enabled = capability?.enabled !== false;
    assert.deepEqual(
        open.capabilities.filter(cap => cap.code === enhanced || cap.code === code),
        enabled ? [{ code, length: 1, aggregation }] : []
    );
    if (enabled) {
        assert.ok(open.buffer.includes(Buffer.from([2, 3, code, 1, aggregation ? 128 : 0])));
        assert.ok(getBgpPacketSummary(open).includes(`Code=${code}, A=${Number(aggregation)}`));
        if (code === enhanced) {
            const tree = { children: [] };
            assert.ok(parseTree(open.buffer, tree).valid);
            assert.ok(JSON.stringify(tree).includes('Aggregation (A)'));
        }
    }
    assert.ok(!open.capabilities.some(cap => cap.code === CAP.ADD_PATH));
    assert.deepEqual(
        open.capabilities.filter(cap => cap.code === 1).map(cap => [cap.afi, cap.safi]),
        [
            [1, 81],
            [2, 81]
        ]
    );
    const params = [2, 6, 1, 4, 0, 1, 0, 81];
    if (!v4Only) params.push(2, 6, 1, 4, 0, 2, 0, 81);
    if (remote !== null) params.push(2, 3, code, 1, remote);
    session.recvMsg(
        Buffer.concat([message(1, [4, 0xfd, 0xe9, 0, 0, 192, 0, 2, id, params.length, ...params]), message(4)])
    );
    const updates = () => sent.filter(entry => entry.type === 2);
    const reaches = () => updates().flatMap(packet => packet.pathAttributes.filter(a => a.mpReach).map(a => a.mpReach));
    const withdrawals = () =>
        updates().flatMap(packet => packet.pathAttributes.filter(a => a.mpUnreach).map(a => a.mpUnreach));
    return { session, socket, updates, reaches, withdrawals };
}

const first = { routerId: '198.51.100.1', asn: 65001, reason: 9, timestamp: '1700000000' };
const second = { routerId: '198.51.100.2', asn: 65002 };
const reporters = [first, second, first, { ...first, reason: 5, timestamp: '1' }];
const input = { addressFamily: v4, ip: '10.2.1.1', mask: 32, reporters };
const generate = options => worker.generateUnreachabilityRoutes('create', { ...input, ...options });

async function run() {
    const normal = connect(2);
    const custom = connect(3, { capability: { enabled: true, code: 251, aggregation: true }, remote: 128 });
    const absent = connect(4, { remote: null, v4Only: true });
    const disabled = connect(5, { capability: { enabled: false }, remote: 128 });
    const onIpv6 = connect(6, { capability: { enabled: true, code: 252, aggregation: true }, ipv6: true });
    const peers = [normal, custom, absent, disabled, onIpv6];
    const noFamily = new BgpSession(0, '192.0.2.8', new Map(), {});
    Object.assign(noFamily, worker.bgpConfigData, {
        localCapFlags: normal.session.localCapFlags,
        unreachabilityCapability: custom.session.unreachabilityCapability
    });
    assert.ok(!parseBgpPacket(noFamily.buildOpenMsg()).capabilities.some(cap => cap.code === 251));
    for (const code of [0, 1, 2, 5, 9, 65, 69, 256, '1.5', 'bad']) {
        assert.throws(
            () =>
                worker.configIpv4Peer('peer', {
                    peerIp: normal.session.peerIp,
                    peerAs: 65001,
                    addressFamily: [v4],
                    openCap: [1],
                    unreachabilityCapability: { enabled: true, code }
                }),
            /能力编号/
        );
        assert.equal(normal.socket.destroyed, undefined);
    }
    const malformed = message(1, [4, 0xfd, 0xe9, 0, 0, 192, 0, 2, 3, 4, 2, 2, 251, 0]);
    assert.equal(parseBgpPacket(malformed, custom.session).valid, false);
    assert.equal(parseBgpPacket(malformed, normal.session).valid, true);
    const otherUse = message(1, [4, 0xfd, 0xe9, 0, 0, 192, 0, 2, 3, 4, 2, 2, enhanced, 0]);
    assert.equal(parseBgpPacket(otherUse, disabled.session).valid, true);
    assert.equal(parseBgpPacket(otherUse, normal.session).valid, false);

    // Code, A bit and the remote capabilities never change the generated list.
    await generate();
    for (const peer of peers) {
        const mp = peer.reaches()[0];
        assert.deepEqual(mp.nlri[0].reporters, reporters);
        const reach = peer.updates()[0].pathAttributes.find(attr => attr.mpReach);
        assert.equal(reach.value.length, 5 + mp.nextHopLength + 2 + mp.nlri[0].nlriLength);
        assert.equal(mp.afi, 1);
        assert.equal(mp.safi, 81);
    }
    assert.equal(normal.reaches()[0].nextHop, '192.0.2.1');
    const original = normal.updates()[0].buffer;
    await generate();
    assert.deepEqual(normal.updates()[1].buffer, original);
    // Clearing the list replaces the announcement without withdrawing the prefix.
    await generate({ reporters: [] });
    for (const peer of peers) {
        const [prefixOnly] = peer.reaches()[2].nlri;
        assert.equal(prefixOnly.prefix, input.ip);
        assert.equal(prefixOnly.nlriLength, 5);
        assert.deepEqual(prefixOnly.reporters, []);
        assert.equal(peer.withdrawals().length, 0);
    }
    worker.deleteRoute('delete', { ...input, reporters: undefined });
    for (const peer of peers) {
        const [withdrawn] = peer.withdrawals()[0].withdrawnRoutes;
        assert.equal(withdrawn.prefix, input.ip);
        assert.equal(withdrawn.nlriLength, 5);
        assert.equal(withdrawn.reporters, undefined);
        const withdrawal = peer
            .updates()
            .at(-1)
            .pathAttributes.find(attr => attr.mpUnreach);
        assert.deepEqual(withdrawal.value, Buffer.from([0, 1, 81, 0, 5, 32, 10, 2, 1, 1]));
    }

    // Incoming reports are parsed for logging only. No storage, relaying or replay.
    const counts = peers.map(peer => peer.updates().length);
    normal.session.recvMsg(original.subarray(0, 22));
    normal.session.recvMsg(original.subarray(22));
    worker.getRoutes('local', { addressFamily: v4 });
    assert.deepEqual(responses.get('local'), { list: [], total: 0 });
    custom.session.recvMsg(message(5, [0, 1, 0, 81]));
    assert.deepEqual(
        peers.map(peer => peer.updates().length),
        counts
    );
    const late = connect(7);
    assert.equal(late.updates().length, 0);

    const large = Array.from({ length: 55 }, (_, reason) => ({ ...first, reason }));
    await generate({ addressFamily: v6, ip: '2001:db8::', mask: 64, count: 7, reporters: large });
    const ipv6 = normal.reaches().filter(mp => mp.afi === 2);
    assert.ok(ipv6.length > 1);
    const routes = ipv6.flatMap(mp => mp.nlri);
    assert.equal(routes.length, 7);
    for (const route of routes) assert.deepEqual(route.reporters, large);
    assert.equal(ipv6[0].nextHopLength, 16);
    assert.ok(!absent.reaches().some(mp => mp.afi === 2));
    normal.session.recvMsg(message(5, [0, 2, 0, 81]));
    assert.equal(normal.reaches().filter(mp => mp.afi === 2).length, ipv6.length * 2);
}

run()
    .finally(() => worker.stopBgp('stop'))
    .then(() => console.log('BGP Unreachability configurable OPEN, exact Reporter lists and withdrawals passed'))
    .catch(error => {
        console.error(error);
        process.exitCode = 1;
    });
