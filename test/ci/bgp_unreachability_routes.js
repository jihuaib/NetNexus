const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
process.env.NODE_ENV = 'test';
const WorkerMessageHandler = require('../../electron/worker/core/workerMessageHandler');
WorkerMessageHandler.prototype.init = function initForTest() {};
const BgpWorker = require('../../electron/worker/bgp/bgpWorker');
const BgpInstance = require('../../electron/worker/bgp/bgpInstance');
const Store = require('../../electron/worker/bgp/bgpRouteSqliteStore');
const { BGP_ADDR_FAMILY: AF } = require('../../electron/const/bgpConst');
const { collectBgpGeneratedRoutes } = require('../../electron/utils/bgp/simulator/bgpRouteGenerator');
const { getNlriRouteKey } = require('../../shared/bgpNlriSequence');

const local = { routerId: '198.51.100.1', localAs: 4200000001 };
const first = { routerId: local.routerId, asn: local.localAs, reason: 9 };
const second = { routerId: '198.51.100.2', asn: 65002, reason: 7, timestamp: '18446744073709551615' };
const familyCases = [
    [AF.IPV4_UNREACHABILITY, 1, '192.0.2.9', 24, '192.0.2.0', '192.0.4.0'],
    [AF.IPV6_UNREACHABILITY, 2, '2001:db8::1', 64, '2001:db8::', '2001:db8:0:2::']
];

async function checkFamily(store, addressFamily, afi, prefix, mask, ip, next) {
    const worker = new BgpWorker();
    worker.bgpConfigData = local;
    worker.routeStore = store;
    const instance = new BgpInstance(0, afi, 81, store);
    worker.bgpInstanceMap.set(instance.instanceKey, instance);
    let result;
    worker.messageHandler.sendSuccessResponse = (_, data) => {
        result = data;
    };
    worker.messageHandler.sendErrorResponse = (_, msg) => {
        throw new Error(msg);
    };

    const config = { addressFamily, prefix, mask };
    const groupId = 'unreach-' + afi;
    const generate = async options =>
        worker.generateUnreachabilityRoutes('generate', { ...config, groupId, ...options });
    const batch = { count: 3, ipStep: 2 };
    const preview = collectBgpGeneratedRoutes({ ...local, ...config, ...batch });
    assert.deepEqual(
        preview.slice(0, 2).map(row => row.ip),
        [ip, next]
    );
    assert.equal(preview[0].pathId, undefined);
    assert.deepEqual(preview[0].reporters, [first]);
    assert.equal(preview[0].origin, 2);
    assert.equal(collectBgpGeneratedRoutes({ ...local, ...config, origin: 0 })[0].origin, 0);
    assert.throws(() => collectBgpGeneratedRoutes({ ...local, ...config, mask: afi === 1 ? 33 : 129 }), /Mask/);
    assert.deepEqual(collectBgpGeneratedRoutes({ ...config, reporters: [] })[0].reporters, []);
    assert.throws(() => collectBgpGeneratedRoutes({ ...local, ...config, addPathEnabled: true }), /ADD-PATH/);
    await assert.rejects(
        generate({ nlriRules: [{ type: 'mpNextHop', mode: 'auto' }, { type: 'addPath' }] }),
        /ADD-PATH/
    );
    await assert.rejects(generate({ routes: [{ ip, mask, pathId: 1 }] }), /ADD-PATH/);
    assert.throws(
        () => store.upsertRoutes(instance.instanceKey, [{ ip, mask, pathId: 1, reporters: [first] }]),
        /ADD-PATH/
    );

    await generate(batch);
    assert.equal(result.added, 3);
    const detailKey = { ip, mask };
    const before = instance.routeMap.get(ip + '|' + mask);
    assert.equal(before.rd, undefined);
    assert.equal(before.pathId, undefined);
    worker.getRouteDetail('detail', { addressFamily, route: detailKey });
    assert.equal(result.addressFamily, addressFamily);
    assert.equal(result.origin, 2);
    assert.deepEqual(result.reporters, [first]);
    assert.equal(result.rd, undefined);
    assert.equal(result.pathId, undefined);

    // Repeated speakers and their original order survive replacement and reopening the database.
    const reporters = [first, second, first, ...Array.from({ length: 50 }, (_, reason) => ({ ...first, reason }))];
    const replacement = {
        routes: [
            { ...detailKey, reporters: [{ routerId: '', asn: '', reason: '9' }, ...reporters.slice(1)] },
            { ip: next, mask, reporters: [first] }
        ]
    };
    await generate(replacement);
    assert.deepEqual([result.updated, result.unchanged, result.deleted], [1, 1, 1]);
    store.close();
    store.open();
    const after = instance.routeMap.get(before.routeKey);
    assert.equal(after.persistentRouteId, before.persistentRouteId);
    assert.equal(after.attrId, before.attrId);
    assert.deepEqual(after.reporters, reporters);
    assert.equal(getNlriRouteKey(config, before), getNlriRouteKey(config, { ...after, pathId: 3 }));
    assert.equal(instance.getAttributeGroupCount(), 1);
    assert.deepEqual(instance.queryRoutePage().list.find(row => row.ip === ip).reporters, reporters);
    await assert.rejects(generate({ groupId: groupId + '-other', reporters: [second] }), /conflicts/);

    await assert.rejects(
        generate({
            routes: [
                { ip: next, mask },
                { ip, mask, reporters: [first, { asn: 1 }] }
            ]
        }),
        /Reporter 2/
    );
    await assert.rejects(generate({ mpNextHop: afi === 1 ? '2001:db8::1' : '192.0.2.1' }), /MP Next Hop/);
    // The NLRI alone fits (150 × 27 bytes plus prefix), but the complete UPDATE does not.
    await assert.rejects(generate({ reporters: Array(150).fill(second) }), /4096/);
    assert.deepEqual(instance.routeMap.get(before.routeKey).reporters, reporters);
    await generate({ count: 2, ipStep: 2, reporters: [] });
    assert.equal(result.updated, 2);
    store.close();
    store.open();
    assert.deepEqual(store.queryDetail(instance.instanceKey, detailKey).reporters, []);
    assert.deepEqual(
        instance.queryRoutePage().list.map(row => row.reporters),
        [[], []]
    );
    await worker.withdrawRouteGroup('withdraw', { groupId });
    assert.equal(result.deleted, 2);
    assert.equal(instance.routeMap.size, 0);

    worker.generateUnreachabilityRoutes('generate', { ...config, ...replacement });
    assert.deepEqual(store.queryDetail(instance.instanceKey, detailKey).reporters, reporters);
    worker.deleteRoute('delete', config);
    assert.deepEqual([...instance.routeMap.keys()], [next + '|' + mask]);
    worker.deleteRoute('delete', { addressFamily, routes: [{ ip: next, mask }] });
    assert.equal(instance.routeMap.size, 0);
}

async function main() {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'bgp-unreachability-'));
    const store = new Store(path.join(dir, 'routes.sqlite')).open();
    try {
        // Simulate an existing v7 database. Adding SAFI 81 must preserve the same ordinary unicast prefix.
        store.upsertRoutes('0|1|1', [{ ip: '192.0.2.0', mask: 24 }]);
        store.db.exec('DROP TABLE bgp_routes_ipv4_unreachability; DROP TABLE bgp_routes_ipv6_unreachability');
        store.close();
        store.open();
        for (const args of familyCases) await checkFamily(store, ...args);
        assert.equal(store.queryPrefix('0|1|1', '192.0.2.0', { prefixLength: 24 }).total, 1);
    } finally {
        store.close();
        fs.rmSync(dir, { recursive: true, force: true });
    }
}

main().then(() => console.log('BGP Unreachability generation and route storage tests passed'));
