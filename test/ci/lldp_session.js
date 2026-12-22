const assert = require('node:assert/strict');
const LldpSession = require('../../electron/utils/lldp/session');
const { decodeFrame, encodeFrame } = require('../../electron/utils/lldp/codec');

let now = 100000;
const endpoints = [];
function createEndpoint(mac) {
    const port = {
        mac,
        queue: [],
        sent: [],
        closed: false,
        read() {
            return this.queue.shift() || null;
        },
        send(frame) {
            assert.equal(this.closed, false);
            this.sent.push(frame);
            // Model a capture driver that also reports local transmissions.
            for (const other of endpoints) other.queue.push(frame);
        },
        close() {
            this.closed = true;
        }
    };
    endpoints.push(port);
    port.session = new LldpSession(
        id => {
            assert.equal(id, mac);
            return port;
        },
        () => now
    );
    return port;
}

const a = createEndpoint('02:00:00:00:00:01');
const b = createEndpoint('02:00:00:00:00:02');
const config = {
    mode: 'both',
    interfaceId: a.mac,
    sourceMac: b.mac,
    chassisId: '02:00:00:00:01:01',
    portId: 'Gi1',
    systemName: '实验交换机',
    deviceType: 'bridge',
    ttl: 10,
    interval: 5
};
for (const invalid of [{ interval: 1 }, { ttl: 9 }, { mode: 'send' }, { systemName: '  ' }, { interval: 5.1 }]) {
    assert.throws(() => a.session.start({ ...config, ...invalid }));
}
assert.equal(a.sent.length, 0);
const listener = { mode: 'listen', interfaceId: b.mac };
b.session.start(listener);
a.session.start(config);
assert.throws(() => a.session.start(config), /已在运行/u);
assert.equal(a.sent.length, 1);
a.session.poll();
b.session.poll();
assert.equal(a.session.getState().rxCount, 0);
let peer = b.session.getState().neighbors[0];
assert.equal(peer.sourceMac, a.mac);
assert.equal(peer.chassisId, config.chassisId);
assert.equal(peer.systemName, config.systemName);
assert.equal(peer.remaining, 10);
now += 4999;
a.session.poll();
assert.equal(a.sent.length, 1);
assert.equal(b.session.getState().neighbors[0].remaining, 6);
now++;
a.session.poll();
b.session.poll();
assert.equal(a.sent.length, 2);
assert.equal(b.session.getState().neighbors.length, 1);
assert.equal(b.session.getState().neighbors[0].remaining, 10);
assert.equal(b.session.getState().rxCount, 2);

const other = { ...config, sourceMac: a.mac, portId: 'Gi2' };
b.queue.push(Buffer.alloc(20), encodeFrame(other));
b.session.poll();
assert.equal(b.session.getState().neighbors.length, 2);
assert.equal(b.session.getState().rxCount, 3);
a.session.stop();
assert.equal(a.closed, true);
assert.equal(decodeFrame(a.sent[2]).ttl, 0);
b.session.poll();
assert.deepEqual(
    b.session.getState().neighbors.map(item => item.portId),
    ['Gi2']
);
now += 10000;
assert.deepEqual(b.session.getState().neighbors, []);
b.queue.push(encodeFrame(other));
b.session.poll();
assert.deepEqual(b.session.clearNeighbors().neighbors, []);
assert.equal(b.session.stop().running, false);
assert.equal(b.closed, true);
assert.deepEqual(b.sent, []);

const broken = createEndpoint('02:00:00:00:00:03');
broken.send = () => {
    throw new Error('link down');
};
assert.throws(() => broken.session.start({ ...config, interfaceId: broken.mac }), /link down/u);
assert.equal(broken.closed, true);
assert.equal(broken.session.getState().running, false);
console.log('LLDP advertisement, discovery, aging and withdrawal tests passed');
