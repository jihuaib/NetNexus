const assert = require('node:assert/strict');

process.env.NODE_ENV = 'test';
const WorkerMessageHandler = require('../../electron/worker/core/workerMessageHandler');
WorkerMessageHandler.prototype.init = function initForTest() {};
const BgpWorker = require('../../electron/worker/bgp/bgpWorker');
const BgpInstance = require('../../electron/worker/bgp/bgpInstance');
const BgpSession = require('../../electron/worker/bgp/bgpSession');
const BgpPeer = require('../../electron/worker/bgp/bgpPeer');
const { freezeCanonicalAttr } = require('../../electron/worker/bgp/bgpPathAttrStore');
const { BGP_PEER_TYPE: PEER, BGP_ADDR_FAMILY: AF, BGP_CAP_FLAGS: FLAGS } = require('../../electron/const/bgpConst');
const { parseBgpPacket } = require('../../electron/utils/bgp/bgpPacketParser');
const { createMrtEncoder } = require('../../electron/utils/bgp/simulator/bgpMrtEncoder');
const {
    buildAttributeRuleContext,
    getGeneratedAttributeValues
} = require('../../electron/utils/bgp/simulator/bgpAttributeRules');

const mixed = {
    type: 'asPath',
    segments: [
        { segmentType: '3', value: '65003' },
        { type: 'asPath', segmentType: 4, mode: 'increment', start: 65004, step: 1 },
        { segmentType: 2, mode: 'list', values: ['100 70000', '200'] },
        { segmentType: 1, mode: 'random', min: 64512, max: 64512 }
    ]
};

function compile(...attributeRules) {
    return buildAttributeRuleContext({ count: 3, attributeRules });
}

function generate(...rules) {
    const { attr } = getGeneratedAttributeValues(compile(...rules), 0);
    return freezeCanonicalAttr({
        ...attr,
        attributePolicy: 'configured',
        configuredAttributes: rules.map(rule => rule.type)
    });
}

const generated = generate(mixed);
const [entry] = generated.pathAttributes;
assert.equal(entry.value, '(65003) [65004] 100 70000 {64512}');
assert.equal(generated.asPath, entry.value);
assert.equal(generated.pathAttributes.length, 1);
assert.ok(Object.isFrozen(entry.segments[2].asNumbers));
assert.deepEqual(entry.segments, [
    { type: 3, asNumbers: [65003] },
    { type: 4, asNumbers: [65004] },
    { type: 2, asNumbers: [100, 70000] },
    { type: 1, asNumbers: [64512] }
]);

function send(attr, peerType, id = 0, legacy = false) {
    const session = new BgpSession(0, '192.0.2.2', new Map());
    Object.assign(session, {
        peerType,
        localAs: 65001,
        advertisedAs: id && peerType === PEER.PEER_TYPE_EBGP ? id : 65001,
        confederationId: id,
        localCapFlags: FLAGS.FOUR_OCTET_AS,
        peerCapFlags: legacy ? 0 : FLAGS.FOUR_OCTET_AS
    });
    const peer = new BgpPeer(session, { afi: 1, safi: 1, getRouteAttr: () => attr });
    const result = peer.buildUpdateMsgIpv4([{ ip: '192.0.2.0', mask: 24 }], 0);
    assert.equal(result.index, 1);
    const packet = parseBgpPacket(result.buffer, { asnSize: legacy ? 2 : 4 });
    assert.ok(packet.valid, packet.error);
    return packet.pathAttributes.map(path => [
        path.typeCode,
        ...path.segments.map(seg => [seg.type, ...seg.asNumbers])
    ]);
}

const input = [
    [3, 65003],
    [4, 65004],
    [2, 100, 70000],
    [1, 64512]
];
assert.deepEqual(send(generated, PEER.PEER_TYPE_IBGP), [[2, ...input]]);
assert.deepEqual(send(generated, PEER.PEER_TYPE_CONFED_IBGP, 65000), [[2, ...input]]);
assert.deepEqual(send(generated, PEER.PEER_TYPE_EBGP), [[2, [2, 65001], ...input]]);
assert.deepEqual(send(generated, PEER.PEER_TYPE_CONFED_EBGP, 65000), [[2, [3, 65001, 65003], ...input.slice(1)]]);
assert.deepEqual(send(generated, PEER.PEER_TYPE_EBGP, 65000), [[2, [2, 65000, 100, 70000], [1, 64512]]]);
assert.deepEqual(send(generated, PEER.PEER_TYPE_CONFED_EBGP, 65000, true), [
    [2, [3, 65001, 65003], [4, 65004], [2, 100, 23456], [1, 64512]],
    [17, [2, 100, 70000], [1, 64512]]
]);

const repeat = generate({ ...mixed, prependLocalAs: false }, { type: 'asPath', value: '123' });
assert.deepEqual(send(repeat, PEER.PEER_TYPE_EBGP), [
    [2, ...input],
    [2, [2, 65001, 123]]
]);
assert.deepEqual(send(repeat, PEER.PEER_TYPE_EBGP, 65000), [
    [2, ...input.slice(2)],
    [2, [2, 65000, 123]]
]);
const full = Array(255).fill(42);
const boundary = generate({ type: 'asPath', segments: [{ value: full.join(' ') }, { value: '' }, { value: '10' }] });
assert.deepEqual(send(boundary, PEER.PEER_TYPE_EBGP), [[2, [2, 65001], [2, ...full], [2, 10]]]);
assert.deepEqual(send(generate({ type: 'asPath', segments: [{ value: '' }] }), PEER.PEER_TYPE_IBGP), [[2]]);
const encoder = createMrtEncoder({
    addressFamily: AF.IPV4_UNC,
    routerId: '192.0.2.1',
    localAs: 65001,
    localIp: '192.0.2.1'
});
const mrt = encoder.encodeRoute({ ip: '192.0.2.0', mask: 24, routeAttr: generated });
assert.equal(mrt.subarray(-31).toString('hex'), '40021c03010000fdeb04010000fdec0202000000640001117001010000fc00');

for (const invalid of [
    null,
    { segments: [] },
    { type: 'med' },
    { segmentType: 0 },
    { mode: 'increment', start: 4294967294, step: 1 },
    { mode: 'random', min: 1, max: 2, maxLength: 256 },
    { mode: 'list', values: [] },
    { value: '1 Invalid' },
    { value: Array(256).fill('1').join(' ') }
]) {
    assert.throws(() => compile({ type: 'asPath', segments: [{ value: '2' }, invalid] }), /第 2 段/);
}
assert.throws(() => compile({ type: 'asPath', segments: [] }), /至少需要/);

// Multicast normally reuses fixed attributes. A variable child prevents that optimization.
async function checkStoredRoutes() {
    const worker = new BgpWorker();
    const instance = new BgpInstance(0, 1, 2);
    worker.bgpInstanceMap.set(instance.instanceKey, instance);
    worker.routeStore = instance.routeStore;
    worker.messageHandler.sendSuccessResponse = () => {};
    worker.messageHandler.sendErrorResponse = (_id, error) => {
        throw new Error(error);
    };
    try {
        await worker.generateMulticastRoutes('generate', {
            addressFamily: AF.IPV4_MULTICAST,
            prefix: '192.0.2.1',
            mask: 32,
            count: 3,
            attributeRules: [mixed]
        });
        const routes = [...instance.routeMap.values()].map(route => route.getRouteInfo(instance.getRouteAttr(route)));
        assert.deepEqual(
            routes.map(route => route.asPath),
            ['(65003) [65004] 100 70000 {64512}', '(65003) [65005] 200 {64512}', '(65003) [65006] 100 70000 {64512}']
        );
        assert.deepEqual(routes[0].pathAttributes, generated.pathAttributes);
    } finally {
        instance.routeStore.close();
    }
}

checkStoredRoutes().then(() => console.log('Mixed AS_PATH generation, storage, wire encoding and MRT export passed'));
