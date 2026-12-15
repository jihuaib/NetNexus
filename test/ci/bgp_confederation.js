const assert = require('node:assert/strict');
process.env.NODE_ENV = 'test';
const WorkerMessageHandler = require('../../electron/worker/core/workerMessageHandler');
WorkerMessageHandler.prototype.init = function initForTest() {};
const BgpWorker = require('../../electron/worker/bgp/bgpWorker');
const BgpSession = require('../../electron/worker/bgp/bgpSession');
const { BGP_ADDR_FAMILY: AF, BGP_PEER_TYPE: TYPE, BGP_PEER_STATE: STATE } = require('../../electron/const/bgpConst');
const { parseBgpPacket } = require('../../electron/utils/bgp/bgpPacketParser');
const { normalizeConfederation } = require('../../shared/bgpConfederation');

const confederation = { enabled: true, identifier: '65000', peers: ['65002', '65003'] };
assert.deepEqual(normalizeConfederation('65001', confederation), {
    enabled: true,
    identifier: 65000,
    peers: [65002, 65003]
});
assert.equal(normalizeConfederation(65001).enabled, false);
assert.equal(normalizeConfederation(65001, { enabled: false, peers: [''] }).enabled, false);
for (const identifier of ['', '0', '65001', 4294967295, 1.5, '1e5', true]) {
    assert.throws(() => normalizeConfederation(65001, { ...confederation, identifier }), { field: 'identifier' });
}
for (const peers of ['65002', [65001], [65000], ['65002', 65002], ['-1'], [false]]) {
    assert.throws(() => normalizeConfederation(65001, { ...confederation, peers }), { field: 'peers' });
}

function start(options) {
    const worker = new BgpWorker();
    worker.messageHandler.sendSuccessResponse = () => {};
    worker.messageHandler.sendErrorResponse = (_id, error) => {
        throw new Error(error);
    };
    worker.messageHandler.sendEvent = () => {};
    worker.startTcpServer = () => {};
    worker.startBgp('start', {
        localAs: '65001',
        routerId: '192.0.2.254',
        addressFamily: [AF.IPV4_UNC, AF.IPV6_UNC],
        confederation: options
    });
    return worker;
}

function configure(worker, ip, asn, openCap = [1, 65]) {
    if (ip.includes(':')) {
        worker.configIpv6Peer('v6', {
            peerIpv6: ip,
            peerIpv6As: String(asn),
            addressFamilyIpv6: [AF.IPV6_UNC],
            openCapIpv6: openCap,
            holdTimeIpv6: 0
        });
    } else {
        worker.configIpv4Peer('v4', {
            peerIp: ip,
            peerAs: String(asn),
            addressFamily: [AF.IPV4_UNC],
            openCap,
            holdTime: 0
        });
    }
    return worker.bgpSessionMap.get(BgpSession.makeKey(0, ip));
}

function connect(session, asn, afi) {
    const sent = [];
    session.tcpConnectSuccess({
        localAddress: afi === 1 ? '192.0.2.254' : '2001:db8::ff',
        write(buffer) {
            sent.push(parseBgpPacket(buffer, { asnSize: 4 }));
            return true;
        },
        destroy() {
            this.destroyed = true;
        }
    });
    // Independent OPEN with one MP family and AS4, followed by KEEPALIVE.
    const open = Buffer.from(
        'ffffffffffffffffffffffffffffffff002d010400000000c00002011002060104000000010206410400000000',
        'hex'
    );
    open.writeUInt16BE(asn, 20);
    open.writeUInt16BE(afi, 33);
    open.writeUInt32BE(asn, 41);
    session.recvMsg(Buffer.concat([open, session.buildKeepAliveMsg()]));
    assert.equal(session.sessState, STATE.ESTABLISHED);
    return sent;
}

async function checkUpdates(afi) {
    const worker = start(confederation);
    try {
        const cases = [
            [65001, TYPE.PEER_TYPE_CONFED_IBGP, 65001, [[2, 64512]]],
            [
                65002,
                TYPE.PEER_TYPE_CONFED_EBGP,
                65001,
                [
                    [3, 65001],
                    [2, 64512]
                ]
            ],
            [65100, TYPE.PEER_TYPE_EBGP, 65000, [[2, 65000, 64512]]]
        ];
        const peers = cases.map(([asn, peerType, advertisedAs, expected], index) => {
            const ip = (afi === 1 ? '192.0.2.' : '2001:db8::') + (index + 1);
            const session = configure(worker, ip, asn);
            assert.equal(session.peerType, peerType);
            const sent = connect(session, asn, afi);
            assert.equal(sent[0].asn, advertisedAs);
            assert.equal(sent[0].capabilities.find(cap => cap.code === 65).as4, advertisedAs);
            assert.throws(() => configure(worker, ip, 65000), /联盟 ID/);
            assert.equal(session.sessState, STATE.ESTABLISHED, 'invalid edit must preserve the established session');
            return { sent, expected, peerType };
        });
        await worker.generateRoutes('generate', {
            addressFamily: afi === 1 ? AF.IPV4_UNC : AF.IPV6_UNC,
            prefix: afi === 1 ? '198.51.100.1' : '2001:db8:100::',
            mask: afi === 1 ? 32 : 64,
            count: 1,
            nlriEncoding: 'auto',
            nlriRules: afi === 1 ? [] : [{ type: 'mpNextHop', mode: 'fixed', value: '2001:db8::1' }],
            attributeRules: [
                { type: 'origin', value: 0 },
                { type: 'asPath', value: '64512' },
                { type: 'localPref', value: 130 },
                ...(afi === 1 ? [{ type: 'nextHop', mode: 'auto' }] : [])
            ]
        });
        for (const { sent, expected, peerType } of peers) {
            const update = sent.find(packet => packet.type === 2);
            assert.ok(update?.valid, update?.error);
            const path = update.pathAttributes.find(attr => attr.typeCode === 2);
            assert.deepEqual(
                path.segments.map(seg => [seg.type, ...seg.asNumbers]),
                expected
            );
            assert.equal(
                update.pathAttributes.some(attr => attr.typeCode === 5),
                peerType !== TYPE.PEER_TYPE_EBGP
            );
        }
    } finally {
        await worker.stopBgp('stop');
    }
}

async function main() {
    assert.throws(() => start({ ...confederation, peers: [65001] }), /Local AS/);
    const worker = start({ ...confederation, peers: [4200000001] });
    try {
        assert.throws(() => configure(worker, '192.0.2.1', 65001, [1]), /AS4/);
        assert.equal(configure(worker, '192.0.2.2', 65001).requiresConfedAs4, true);
        assert.equal(configure(worker, '192.0.2.3', 65100, [1]).requiresConfedAs4, false);
        // The extra confederation segment and LOCAL_PREF together exceed 4096 bytes
        // at a length that still fits both same-member and external sessions.
        const ipv6 = worker.bgpInstanceMap.get('0|2|1');
        const validate = worker.createMpUpdateValidator(ipv6, 'IPv6');
        const route = count => ({
            ip: '2001:db8::',
            mask: 64,
            mpNextHop: '2001:db8::1',
            _routeAttr: { asPath: Array(count).fill('64512').join(' ') }
        });
        validate(route(1000));
        assert.throws(() => validate(route(1001)), /4096/);
    } finally {
        await worker.stopBgp('stop');
    }
    for (const afi of [1, 2]) await checkUpdates(afi);
    console.log('BGP confederation configuration and simultaneous IPv4/IPv6 peer announcements passed');
}

main().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
