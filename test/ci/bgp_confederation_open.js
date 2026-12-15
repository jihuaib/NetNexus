const assert = require('assert').strict;

process.env.NODE_ENV = 'test';
const BgpSession = require('../../electron/worker/bgp/bgpSession');
const { parseBgpPacket } = require('../../electron/utils/bgp/bgpPacketParser');
const {
    BGP_CAP_FLAGS: flags,
    BGP_PACKET_TYPE: type,
    BGP_PEER_STATE: state,
    BGP_PEER_TYPE: peer
} = require('../../electron/const/bgpConst');

function makeSession(overrides) {
    const session = new BgpSession(0, '2001:db8::2', new Map(), {});
    return Object.assign(session, {
        localAs: 65001,
        peerAs: 65002,
        confederationId: 65000,
        advertisedAs: 65001,
        peerType: peer.PEER_TYPE_CONFED_EBGP,
        requiresConfedAs4: false,
        routerId: '192.0.2.1',
        holdTime: 90,
        localCapFlags: flags.FOUR_OCTET_AS,
        ...overrides
    });
}

function connect(session) {
    const socket = {
        localAddress: '2001:db8::1',
        destroyed: false,
        writes: [],
        write(bytes) {
            const packet = parseBgpPacket(bytes);
            assert.equal(packet.valid, true, packet.error);
            this.writes.push(packet);
            return true;
        },
        destroy() {
            this.destroyed = true;
        }
    };
    session.tcpConnectSuccess(socket);
    const [open] = socket.writes;
    assert.equal(open.type, type.OPEN);
    assert.equal(open.asn, session.advertisedAs > 65535 ? 23456 : session.advertisedAs);
    assert.equal(
        open.capabilities.find(cap => cap.code === 65)?.as4,
        session.localCapFlags ? session.advertisedAs : undefined
    );
    return socket;
}

function remoteHandshake(asn, as4 = true, myAs) {
    const remote = new BgpSession(0, '2001:db8::1', new Map(), {});
    remote.localAs = asn;
    remote.routerId = '192.0.2.2';
    remote.localCapFlags = as4 ? flags.FOUR_OCTET_AS : 0;
    const open = remote.buildOpenMsg();
    if (myAs !== undefined) open.writeUInt16BE(myAs, 20);
    return Buffer.concat([open, remote.buildKeepAliveMsg()]);
}

function establish(session, handshake) {
    const expectedType = session.peerType;
    const socket = connect(session);
    try {
        session.recvMsg(handshake);
        assert.equal(socket.writes[1].type, type.KEEPALIVE);
        assert.equal(session.sessState, state.ESTABLISHED);
        assert.equal(session.peerType, expectedType);
    } finally {
        session.handleSocketClosed(socket);
    }
}

function reject(session, handshake, subcode, data = []) {
    const socket = connect(session);
    session.recvMsg(handshake);
    // The coalesced KEEPALIVE must not revive a rejected connection.
    assert.deepEqual(
        socket.writes.map(packet => packet.type),
        [type.OPEN, type.NOTIFICATION]
    );
    const notification = socket.writes[1];
    assert.equal(notification.errorCode, 2);
    assert.equal(notification.errorSubcode, subcode);
    assert.deepEqual(notification.data, Buffer.from(data));
    assert.equal(socket.destroyed, true);
    assert.equal(session.sessState, state.IDLE);
    assert.equal(session.holdTimer, null);
    assert.equal(session.socket, null);
    assert.equal(session.packetBuffer.length, 0);
}

establish(makeSession({ peerType: peer.PEER_TYPE_CONFED_IBGP, peerAs: '65001' }), remoteHandshake(65001));
establish(makeSession({ localCapFlags: 0 }), remoteHandshake(65002, false));
establish(makeSession({ peerAs: 4200000002, requiresConfedAs4: true }), remoteHandshake(4200000002));

const member = makeSession({ localAs: 4200000001, advertisedAs: 4200000001, requiresConfedAs4: true });
reject(member, remoteHandshake(65002, false), 7, [65, 4, 0xfa, 0x56, 0xea, 0x01]);
establish(member, remoteHandshake(65002));

const external = makeSession({
    peerAs: 65100,
    peerType: peer.PEER_TYPE_EBGP,
    confederationId: 4200000000,
    advertisedAs: 4200000000
});
reject(external, remoteHandshake(65001, false), 2);
reject(external, remoteHandshake(4200000002, true, 65100), 2);
// The configured external identity survives rejection, successful establishment and reconnection.
establish(external, remoteHandshake(65100, true, 65001));
establish(external, remoteHandshake(65100, false));
assert.equal(external.localAs, 65001);
assert.equal(external.advertisedAs, 4200000000);

console.log('BGP confederation OPEN, AS4, peer validation and reconnect tests passed');
