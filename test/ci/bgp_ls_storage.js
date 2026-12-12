const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
process.env.NODE_ENV = 'test';
const WorkerMessageHandler = require('../../electron/worker/core/workerMessageHandler');
WorkerMessageHandler.prototype.init = function () {};
const { BGP_ADDR_FAMILY: AF } = require('../../electron/const/bgpConst');
const BgpWorker = require('../../electron/worker/bgp/bgpWorker');
const BgpInstance = require('../../electron/worker/bgp/bgpInstance');
const BgpRouteSqliteStore = require('../../electron/worker/bgp/bgpRouteSqliteStore');

const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'netnexus-bgp-ls-'));
const database = path.join(directory, 'routes.sqlite');
const worker = new BgpWorker();
const results = new Map();
worker.messageHandler.sendSuccessResponse = (id, data) => results.set(id, data);
worker.messageHandler.sendErrorResponse = (_id, message) => {
    throw new Error(message);
};
function reopen() {
    worker.routeStore?.close();
    worker.routeStore = new BgpRouteSqliteStore(database);
    for (const safi of [71, 72]) {
        const instance = new BgpInstance(0, 16388, safi, worker.routeStore);
        worker.bgpInstanceMap.set(instance.instanceKey, instance);
    }
}
const prefix = { routeType: 3, protocolId: 3, routerId: '1.1.1.1', prefix: '192.0.2.0', mask: 24, prefixMetric: 10 };
const generate = (groupId, config = {}) =>
    worker.generateLinkStateRoutes('generate', { addressFamily: AF.LINK_STATE, groupId, ...prefix, ...config });
const list = (addressFamily = AF.LINK_STATE) => {
    worker.getRoutes('page', { addressFamily, page: 1, pageSize: 10 });
    return results.get('page').list;
};

async function run() {
    reopen();
    await generate('prefix');
    const original = list()[0];
    await generate('prefix', { prefixMetric: 0 });
    assert.equal(results.get('generate').updated, 1);
    assert.equal(results.get('generate').deleted, 0);
    assert.equal(list()[0].rawNlri, original.rawNlri);
    assert.equal(list()[0].bgpLs[0].display, '0');
    await assert.rejects(generate('conflict', { prefix: '192.0.2.255', prefixMetric: 99 }), /conflicts with/);
    await generate('other-node', { routerId: '1.1.1.2' });
    await generate('other-domain', { identifier: '0x1000000000000000' });
    const vpn = { addressFamily: AF.LINK_STATE_VPN, vpn: false };
    await generate('vpn-a', { ...vpn, rd: '65000:1' });
    await generate('vpn-b', { ...vpn, rd: '65000:2' });
    const before = list();
    assert.equal(new Set(before.map(row => row.rawNlri)).size, 3);
    assert.deepEqual(
        list(AF.LINK_STATE_VPN)
            .map(row => row.rd)
            .sort(),
        ['65000:1', '65000:2']
    );

    // A failed replacement must leave the group intact, even without a connected peer.
    await assert.rejects(generate('prefix', { routes: [prefix, { ...prefix, mask: 33 }] }), /mask/);
    await assert.rejects(
        generate('prefix', {
            attributeRules: [{ type: 'custom', typeCode: 200, value: 'ab'.repeat(4050) }]
        }),
        /4096/
    );
    assert.throws(() => generate('prefix', { nlriRules: [] }), /MP Next Hop/);
    reopen();
    assert.deepEqual(list(), before);
    for (const row of list(AF.LINK_STATE_VPN)) {
        worker.getRouteDetail('detail', { addressFamily: row.addressFamily, route: row });
        assert.equal(results.get('detail').rd, row.rd);
        assert.equal(results.get('detail').bgpLs[0].display, '10');
        assert.equal(results.get('detail').descriptors.find(tlv => tlv.type === 265).value, '192.0.2.0/24');
    }
    await worker.withdrawRouteGroup('withdraw', { groupId: 'vpn-a' });
    assert.deepEqual(
        list(AF.LINK_STATE_VPN).map(row => row.rd),
        ['65000:2']
    );
    worker.deleteRoute('delete', { addressFamily: AF.LINK_STATE, ...prefix });
    assert.equal(results.get('delete').deleted, 1);
    assert.equal(
        list().some(row => row.rawNlri === original.rawNlri),
        false
    );
    await worker.deleteAllRoutesByFamily('clear', { addressFamily: AF.LINK_STATE });
    assert.equal(list().length, 0);
    assert.equal(list(AF.LINK_STATE_VPN).length, 1);

    const sid = {
        routeType: 6,
        protocolId: 6,
        lsSid: '2001:db8::1',
        mtId: 0,
        sidStructure: '32/16/16/0'
    };
    await generate('sid', sid);
    const sidNlri = list()[0].rawNlri;
    await assert.rejects(generate('sid', { routes: [{ routeType: 6, rawNlri: sidNlri }] }), /1250/);
    await generate('sid', { ...sid, endpointBehavior: 5 });
    assert.equal(results.get('generate').updated, 1);
    assert.equal(list()[0].rawNlri, sidNlri);
    await generate('other-mt', { ...sid, mtId: 2 });
    await assert.rejects(generate('dup-sid', { ...sid, algorithm: 128 }), /conflicts with/);
    await generate('links', {
        routeType: 2,
        protocolId: 6,
        remoteRouterId: '2.2.2.2',
        localLinkId: 1,
        remoteLinkId: 2,
        count: 2,
        endXSid: '2001:db8:5::1'
    });
    const policy = {
        ...vpn,
        rd: '65000:10',
        routeType: 5,
        protocolId: 9,
        asn: 65000,
        headend: '192.0.2.1',
        endpoint: '2001:db8:4::1',
        color: 10,
        discriminator: 1,
        originatorAs: 65000,
        originatorAddress: '192.0.2.2',
        segments: '2001:db8::a,2001:db8::b'
    };
    await generate('candidate', policy);
    await generate('candidate', { ...policy, preference: 200 });
    assert.equal(results.get('generate').updated, 1);
    assert.equal(results.get('generate').deleted, 0);
    await assert.rejects(generate('candidate', { ...policy, segments: Array(160).fill('2001:db8::1') }), /4096/);
    // Only the negotiated four-octet AS_PATH pushes this UPDATE over the limit.
    await assert.rejects(
        generate('candidate', {
            ...policy,
            segments: Array(150).fill('2001:db8::1'),
            attributeRules: [{ type: 'asPath', value: Array(60).fill('65002').join(' ') }]
        }),
        /4096/
    );
    reopen();
    const restored = list();
    assert.deepEqual(
        restored
            .filter(row => row.routeType === 2)
            .map(row => row.bgpLs.find(t => t.type === 1106).sid)
            .sort(),
        ['2001:db8:5::1', '2001:db8:5::2']
    );
    const sids = restored.filter(row => row.routeType === 6);
    assert.deepEqual(sids.map(row => row.mtId).sort(), [0, 2]);
    assert.equal(sids.find(row => row.mtId === 0).lsSid, sid.lsSid);
    assert.equal(sids.find(row => row.mtId === 0).bgpLs[0].endpointBehavior, 5);
    const restoredPolicy = list(AF.LINK_STATE_VPN).find(row => row.routeType === 5);
    assert.equal(restoredPolicy.rd, policy.rd);
    assert.equal(restoredPolicy.bgpLs.find(t => t.type === 1202).preference, 200);
    assert.deepEqual(restoredPolicy.bgpLs.find(t => t.type === 1205).segments, policy.segments.split(','));
    await worker.withdrawRouteGroup('withdraw', { groupId: 'candidate' });
    assert.equal(list(AF.LINK_STATE_VPN).length, 1);
    console.log('BGP-LS group identity, atomic replacement, offline validation, persistence and deletion passed');
}

run()
    .catch(error => {
        console.error(error);
        process.exitCode = 1;
    })
    .finally(() => {
        worker.routeStore?.close();
        fs.rmSync(directory, { recursive: true, force: true });
    });
