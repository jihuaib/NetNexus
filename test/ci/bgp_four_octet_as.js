const assert = require('assert');

process.env.NODE_ENV = 'test';

const BgpConst = require('../../electron/const/bgpConst');
const BgpSession = require('../../electron/worker/bgp/bgpSession');
const { parseBgpPacket } = require('../../electron/utils/bgp/bgpPacketParser');

function makeSocket() {
    return {
        localAddress: '192.0.2.1',
        destroyed: false,
        writes: [],
        write(buffer) {
            this.writes.push(Buffer.from(buffer));
            return true;
        },
        destroy() {
            this.destroyed = true;
        }
    };
}

function makeHeader(type, length) {
    const header = Buffer.alloc(19, 0xff);
    header.writeUInt16BE(length, 16);
    header[18] = type;
    return header;
}

// Encode the remote OPEN independently of BgpSession's outbound builder.
function makeRemoteOpen(myAs, as4) {
    const capability = as4 === undefined ? Buffer.alloc(0) : Buffer.alloc(8);
    if (as4 !== undefined) {
        capability.set([2, 6, 65, 4]);
        capability.writeUInt32BE(as4, 4);
    }
    const body = Buffer.alloc(10);
    body[0] = 4;
    body.writeUInt16BE(myAs, 1);
    body.writeUInt16BE(0, 3);
    body.set([192, 0, 2, 2], 5);
    body[9] = capability.length;
    return Buffer.concat([makeHeader(1, 19 + body.length + capability.length), body, capability]);
}

function makeSession(localAs, enableAs4 = true) {
    const session = new BgpSession(0, '192.0.2.2', new Map(), {});
    session.localAs = localAs;
    session.routerId = '192.0.2.1';
    session.holdTime = 0;
    session.localCapFlags = enableAs4 ? BgpConst.BGP_CAP_FLAGS.FOUR_OCTET_AS : 0;
    return session;
}

function checkHandshake(localAs, remote, expectedPeerType, enableAs4 = true) {
    const session = makeSession(localAs, enableAs4);
    const socket = makeSocket();
    try {
        session.tcpConnectSuccess(socket);
        assert.strictEqual(session.sessState, BgpConst.BGP_PEER_STATE.OPEN_SENT);
        const outbound = parseBgpPacket(socket.writes[0]);
        assert.strictEqual(outbound.valid, true, outbound.error);
        assert.strictEqual(outbound.type, BgpConst.BGP_PACKET_TYPE.OPEN);
        assert.strictEqual(outbound.asn, Number(localAs) > 65535 ? 23456 : Number(localAs));
        const capability = outbound.capabilities.find(cap => cap.code === 65);
        if (enableAs4) assert.strictEqual(capability.as4, Number(localAs));
        else assert.strictEqual(capability, undefined);

        session.recvMsg(makeRemoteOpen(remote.myAs, remote.as4));
        assert.strictEqual(session.sessState, BgpConst.BGP_PEER_STATE.OPEN_CONFIRM);
        assert.strictEqual(session.peerType, expectedPeerType, `peer classification for local AS ${localAs}`);
        assert.strictEqual(socket.writes[1][18], BgpConst.BGP_PACKET_TYPE.KEEPALIVE);
        session.recvMsg(makeHeader(4, 19));
        assert.strictEqual(session.sessState, BgpConst.BGP_PEER_STATE.ESTABLISHED);
    } finally {
        session.resetSession();
    }
}

const ibgp = BgpConst.BGP_PEER_TYPE.PEER_TYPE_IBGP;
const ebgp = BgpConst.BGP_PEER_TYPE.PEER_TYPE_EBGP;
const asNumbers = [65000, 65535, 65536, 70000, 2147483647, 2147483648, 4200000000, 4200000001, 4294967294];

for (const asn of asNumbers) {
    const myAs = asn > 65535 ? 23456 : asn;
    checkHandshake(asn, { myAs, as4: asn }, ibgp);
    const differentAs = asn === 4294967294 ? asn - 1 : asn + 1;
    checkHandshake(asn, { myAs: differentAs > 65535 ? 23456 : differentAs, as4: differentAs }, ebgp);
}

checkHandshake('4200000001', { myAs: 23456, as4: 4200000001 }, ibgp);
checkHandshake('4294967294', { myAs: 23456, as4: 4294967293 }, ebgp);

// A negotiated capability is authoritative even when the two-byte field disagrees.
checkHandshake(65000, { myAs: 65000, as4: 65001 }, ebgp);
checkHandshake(65000, { myAs: 65001, as4: 65000 }, ibgp);

// Peers without AS4 support retain the original two-byte AS comparison.
checkHandshake(65000, { myAs: 65000 }, ibgp);
checkHandshake(65000, { myAs: 65001 }, ebgp);
checkHandshake(65000, { myAs: 65000 }, ibgp, false);
checkHandshake(65000, { myAs: 65001 }, ebgp, false);
checkHandshake(65000, { myAs: 65000, as4: 4200000001 }, ibgp, false);
checkHandshake(65000, { myAs: 65001, as4: 65000 }, ebgp, false);

console.log('BGP four-octet AS OPEN and handshake tests passed');
