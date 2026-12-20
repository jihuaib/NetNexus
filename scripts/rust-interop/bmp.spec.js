// Counterpart of test/integration/bgp/bmp.js. Use its peer, route plan and
// expected projections. The collector is the authenticated standalone Rust app.
const assert = require('node:assert/strict');
const { test, expect, host, port } = require('../rust-e2e/server');
const ipaddr = require('ipaddr.js');

const BmpConst = require('../../electron/const/bmpConst');
const { BGP_SAFI_TYPE: SAFI, BGP_PATH_ATTR: ATTR } = require('../../electron/const/bgpConst');
const { getAddrFamilyType } = require('../../electron/utils/bgp/bgpUtils');
const { formatSrPolicyPrefix } = require('../../shared/bgpNlriPrefix');
const { routeTypes: lsRouteTypes } = require('../../shared/bgpLsPrefix');
const { GOBGP_BMP_ADDRESS_FAMILIES, GoBgpBmpLab, PEER_AS, PEER_ROUTER_ID } = require('../e2e-support/gobgp-bmp-lab');

const timeout = Number(process.env.GOBGP_BMP_E2E_TIMEOUT_MS) || 4 * 60 * 1000;
const poll = { timeout, intervals: [500] };
const { ACTIVE, STALE, ALL } = BmpConst.BMP_ROUTE_STATE_FILTER;
const { PRE_ADJ_RIB_IN, ADJ_RIB_IN } = BmpConst.BMP_BGP_RIB_TYPE;

function collector(app) {
    const post = (resource, body) => app.api('bmp/' + resource, 'POST', body);
    return {
        clients: () => app.api('bmp/clients'),
        sessions: client => post('monitor/sessions', { client }),
        instances: client => post('monitor/instances', { client }),
        reports: client => post('monitor/sessions/statistics', { client }),
        persistence: () => app.api('bmp/persistence'),
        routes: query => post('routes/query', { page: 1, pageSize: 1, includeTotal: true, ...query }),
        peerRoutes: query => post('monitor/sessions/routes', query),
        localRoutes: query => post('monitor/instances/routes', query)
    };
}

function normalizeIp(value) {
    try {
        return ipaddr.parse(String(value)).toString();
    } catch (_error) {
        return String(value);
    }
}

function familyType(family) {
    const value = getAddrFamilyType(family.afi, family.safi);
    assert.notEqual(value, undefined, `${family.name} must have a NetNexus address-family mapping`);
    return value;
}

function findSession(sessions, address) {
    const normalizedAddress = normalizeIp(address);
    return sessions.find(
        item => normalizeIp(item.sessionIp) === normalizedAddress && Number(item.sessionAs) === PEER_AS
    );
}

async function waitForPeers(bmp, lab, state) {
    let snapshot;
    await expect
        .poll(async () => {
            const client = (await bmp.clients()).find(item => item.bmpVersion === BmpConst.BMP_VERSION.V3);
            if (!client) return [];
            const sessions = await bmp.sessions(client);
            const ipv4Session = findSession(sessions, lab.peerIp);
            const ipv6Session = findSession(sessions, lab.peerIpv6);
            snapshot = { client, ipv4Session, ipv6Session };
            return [ipv4Session?.sessionState, ipv6Session?.sessionState];
        }, poll)
        .toEqual([state, state]);
    return snapshot;
}

function validatePeerMetadata(snapshot, lab) {
    assert.equal(snapshot.client.bmpVersion, BmpConst.BMP_VERSION.V3);
    assert.equal(snapshot.client.sysName, 'netnexus-gobgp-router');
    assert.match(snapshot.client.sysDesc, /GoBGP/i);

    for (const [transport, session] of [
        ['ipv4', snapshot.ipv4Session],
        ['ipv6', snapshot.ipv6Session]
    ]) {
        assert.equal(session.sessionRouterId, PEER_ROUTER_ID);
        assert.equal(session.sessionState, BmpConst.BMP_SESSION_STATE.PEER_UP);
        assert.ok(session.ribTypes.includes(BmpConst.BMP_BGP_RIB_TYPE.PRE_ADJ_RIB_IN));
        assert.ok(session.ribTypes.includes(BmpConst.BMP_BGP_RIB_TYPE.ADJ_RIB_IN));

        const expectedTypes = GOBGP_BMP_ADDRESS_FAMILIES.filter(family => family.transport === transport).map(
            familyType
        );
        expectedTypes.forEach(type => {
            assert.ok(
                session.enabledAddrFamilyTypes.includes(type),
                `${transport} peer should advertise address-family type ${type}`
            );
        });
    }

    assert.equal(normalizeIp(snapshot.ipv4Session.sessionIp), normalizeIp(lab.peerIp));
    assert.equal(normalizeIp(snapshot.ipv6Session.sessionIp), normalizeIp(lab.peerIpv6));
}

async function loadFamilyContexts(bmp, snapshot, lab) {
    const instances = await bmp.instances(snapshot.client);
    const ipv4 = instances.find(instance => instance.afi === 1 && instance.safi === 1);
    assert.ok(ipv4, 'GoBGP should advertise its IPv4 unicast Loc-RIB');
    const advertisedFamilies = Object.keys(ipv4.sendAddPathMap);
    assert.ok(advertisedFamilies.length > lab.routePlan.length, 'the GoBGP OPEN must also advertise empty tables');
    assert.deepEqual(
        instances.map(instance => `${instance.afi}|${instance.safi}`).sort(),
        advertisedFamilies.sort(),
        'every Loc-RIB family in the GoBGP Peer Up must have its own selectable table'
    );
    const expectedCounts = new Map(
        lab.routePlan.map(({ family, routes }) => [`${family.afi}|${family.safi}`, routes.length])
    );
    for (const instance of instances) {
        const family = `${instance.afi}|${instance.safi}`;
        assert.equal(instance.routeSummary.total, expectedCounts.get(family) ?? 0, `Loc-RIB count for ${family}`);
        assert.ok(instance.addrFamilyName, `missing Loc-RIB display name for ${family}`);
        assert.equal(instance.routeScopes[0].addrFamilyName, instance.addrFamilyName);
    }
    assert.deepEqual(
        instances
            .filter(instance => instance.safi === 7)
            .map(instance => instance.addrFamilyName)
            .sort(),
        ['IPv4 Encap', 'IPv6 Encap']
    );
    return lab.routePlan.map(plan => {
        const af = familyType(plan.family);
        const session = plan.family.transport === 'ipv4' ? snapshot.ipv4Session : snapshot.ipv6Session;
        const instance = instances.find(item => Number(item.addrFamilyType) === af);
        assert.ok(instance, `${plan.family.name} should have a Loc-RIB instance`);
        return { ...plan, af, instance, session };
    });
}

async function waitForTotal(bmp, routeState, expected) {
    await expect
        .poll(async () => (await bmp.routes({ routeState })).total, {
            ...poll,
            message: routeState + ' persisted routes'
        })
        .toBe(expected);
}

async function checkViews(bmp, client, contexts, routeState, expected) {
    const query = { client, routeState, page: 1, pageSize: 1 };
    for (const { family, session, af, instance } of contexts) {
        const views = await Promise.all([
            bmp.peerRoutes({ ...query, session, af, ribType: PRE_ADJ_RIB_IN }),
            bmp.peerRoutes({ ...query, session, af, ribType: ADJ_RIB_IN }),
            bmp.localRoutes({ ...query, instance })
        ]);
        assert.deepEqual(
            views.map(view => view.total),
            expected(family),
            family.name + ' ' + routeState + ' pre/post/Loc-RIB counts'
        );
    }
}

function sampleFilter(family, route) {
    if (family.safi === SAFI.SAFI_SR_POLICY) {
        return formatSrPolicyPrefix({
            distinguisher: family.afi + route.index,
            color: 100,
            endpoint: route.prefix.split('/')[0]
        });
    }
    if (family.safi === SAFI.SAFI_FLOW_SPEC) {
        const [address, length] = route.prefix.split('/');
        return `dst=${normalizeIp(address)}/${length}; proto = 6; dst-port = 443`;
    }
    if (family.safi === SAFI.SAFI_BGP_LS) {
        const type = (route.index % 4) + 1;
        const identifier = (Math.floor(route.index / 4) + 1).toString(16).padStart(16, '0');
        return `bgp-ls:${lsRouteTypes[type]} · ${type === 4 ? 'OSPFv3' : 'OSPFv2'} id=0x${identifier}`;
    }
    return route.prefix;
}

function assertSampleSemantics(family, routes) {
    routes.forEach(route => {
        assert.equal(Number(route.afi), family.afi, `${family.name} sample AFI`);
        assert.equal(Number(route.safi), family.safi, `${family.name} sample SAFI`);
        assert.equal(Number(route.addrFamilyType), familyType(family), `${family.name} sample address-family type`);
        assert.equal(route.routeState, BmpConst.BMP_ROUTE_STATE.ACTIVE, `${family.name} sample state`);
        const attributes = route.pathAttributes;
        if (family.safi === SAFI.SAFI_SR_POLICY) {
            const tunnel = attributes.find(attr => attr.typeCode === ATTR.TUNNEL_ENCAPSULATION).tunnelEncapsulation;
            assert.equal(tunnel.valid, true);
            const list = tunnel.tlvs[0].subTlvs.find(tlv => tlv.name === 'Segment List');
            const mpls = route.nlriDetail.distinguisher % 2 === 1;
            assert.deepEqual(
                list.subTlvs.map(tlv => tlv.value),
                mpls ? [1, 16001, 16002] : [1, '2001:db8:73::1', '2001:db8:73::2']
            );
            const rt = attributes.find(attr => attr.typeCode === ATTR.EXTENDED_COMMUNITIES).extCommunities[0];
            assert.equal(rt.formatted, `RT ${family.rt}`);
        } else if (family.safi === SAFI.SAFI_FLOW_SPEC) {
            const rate = attributes.find(attr => attr.typeCode === ATTR.EXTENDED_COMMUNITIES).rawValueHex;
            // Traffic-rate-bytes: type/subtype, zero ASN, IEEE 754 bytes per second.
            assert.equal(rate, '8006000049742400');
        } else if (family.safi === SAFI.SAFI_BGP_LS) {
            const value = attributes.find(attr => attr.typeCode === ATTR.BGP_LS).rawValueHex;
            const expectedTlv = { 1: 1026, 2: 1092, 3: 1155, 4: 1155 };
            assert.equal(Buffer.from(value, 'hex').readUInt16BE(), expectedTlv[route.routeType]);
        }
    });

    if (family.key === 'vpnv4' || family.key === 'vpnv6') {
        routes.forEach(route => assert.equal(route.rd, family.rd, `${family.name} route distinguisher`));
    }
    if (family.key === 'l2vpn-evpn') {
        routes.forEach(route => assert.equal(Number(route.routeType), 5, 'GoBGP static EVPN routes should be RT-5'));
    }
}

async function assertBoundarySamples(bmp, contexts) {
    for (const context of contexts) {
        const firstSamples = { [SAFI.SAFI_BGP_LS]: 4, [SAFI.SAFI_SR_POLICY]: 2 }[context.family.safi] || 1;
        const samples = [...context.routes.slice(0, firstSamples), context.routes[context.routes.length - 1]];
        const prefixes = new Set(samples.map(route => sampleFilter(context.family, route)));
        for (const prefixFilter of prefixes) {
            const sample = await bmp.routes({
                afi: context.family.afi,
                safi: context.family.safi,
                prefixFilter,
                routeState: BmpConst.BMP_ROUTE_STATE_FILTER.ACTIVE,
                pageSize: 10
            });
            assert.equal(sample.total, 3, `${context.family.name} ${prefixFilter} should exist in all three views`);
            assertSampleSemantics(context.family, sample.list);
            assert.deepEqual(
                new Set(sample.list.map(route => route.scopeKind)),
                new Set(['peer', 'loc-rib']),
                `${context.family.name} sample scopes`
            );
            assert.deepEqual(
                new Set(sample.list.map(route => route.ribType)),
                new Set([PRE_ADJ_RIB_IN, ADJ_RIB_IN, 'loc-rib']),
                `${context.family.name} ${prefixFilter} RIB projections`
            );
        }
    }
}

async function assertLiveSentinelProjection(bmp, contexts, routeState, expected) {
    for (const context of contexts.filter(item => item.family.liveWithdraw)) {
        const sample = await bmp.routes({
            afi: context.family.afi,
            safi: context.family.safi,
            prefixFilter: sampleFilter(context.family, context.routes[0]),
            routeState,
            pageSize: 10
        });
        assert.equal(
            sample.total,
            expected,
            `${context.family.name} sentinel should have ${expected} current ${routeState} projections`
        );
    }
}

async function waitForStatistics(bmp, client) {
    const { NUM_ADJ_RIB_IN, NUM_LOC_RIB } = BmpConst.BMP_STATS_TYPE;
    await expect
        .poll(async () => {
            const stats = (await bmp.reports(client)).flatMap(report => report.statistics);
            return [NUM_ADJ_RIB_IN, NUM_LOC_RIB].map(type =>
                stats.some(item => item.type === type && Number(item.value) > 0)
            );
        }, poll)
        .toEqual([true, true]);
}

test('GoBGP BMPv3 on Rust collects dual-stack pre/post-policy and Loc-RIB routes through peer shutdown', async ({
    app
}, testInfo) => {
    test.setTimeout(timeout + 10 * 60 * 1000); // Allow a first-time build of the Go peer.
    const collectorPort = await port();
    const lab = new GoBgpBmpLab({ collectorHost: host, collectorPort });
    const bmp = collector(app);
    const { revision } = await app.config('bmp', {
        port: collectorPort,
        bmpV4TlvDraft: BmpConst.BMP_V4_TLV_DRAFT.DRAFT_20,
        pathMarkingTlvType: BmpConst.BMP_ROUTE_MONITORING_TLV_TYPE.PATH_MARKING
    });
    const setRunning = running => app.api('bmp/runtime', 'PUT', { running, revision });
    let started = false;
    try {
        const start = Date.now();
        // Seed GoBGP before the collector connects, matching the original replay.
        await lab.start({ waitForCollector: false });
        const { received } = await lab.getStatus();
        assert.equal(
            Object.values(received).reduce((sum, count) => sum + count, 0),
            lab.expectedSourceRouteCount
        );
        started = (await setRunning(true)).running;
        assert.equal(started, true);

        // Rust publishes the Peer Up before the first post-policy scope exists.
        // Read one consistent session snapshot after all three views commit.
        await waitForTotal(bmp, ACTIVE, lab.expectedPersistedRouteCount);
        const snapshot = await waitForPeers(bmp, lab, BmpConst.BMP_SESSION_STATE.PEER_UP);
        validatePeerMetadata(snapshot, lab);
        const { client } = snapshot;
        const ingestMs = Date.now() - start;
        const contexts = await loadFamilyContexts(bmp, snapshot, lab);
        const size = family => lab.getFamilyPlan(family.key).routes.length;
        await checkViews(bmp, client, contexts, ACTIVE, family => Array(3).fill(size(family)));
        await assertBoundarySamples(bmp, contexts);

        const ipv4 = contexts.find(c => c.family.key === 'ipv4-unicast');
        const pre = await bmp.peerRoutes({
            client,
            session: ipv4.session,
            af: ipv4.af,
            ribType: PRE_ADJ_RIB_IN,
            page: 1,
            pageSize: 10,
            routeState: ACTIVE,
            prefixFilter: ipv4.routes[0].prefix
        });
        assert.equal(pre.total, 1);
        assert.equal(pre.list[0].nextHop, lab.peerIp);
        assert.equal(String(pre.list[0].asPath).trim(), String(PEER_AS));
        await waitForStatistics(bmp, client);

        await lab.withdrawSentinels();
        await waitForTotal(bmp, ACTIVE, lab.expectedPersistedRouteCount - lab.sentinelCount * 3);
        await checkViews(bmp, client, contexts, ACTIVE, family =>
            Array(3).fill(size(family) - Number(family.liveWithdraw))
        );
        await assertLiveSentinelProjection(bmp, contexts, ALL, 0);

        await lab.restoreSentinels();
        await waitForTotal(bmp, ACTIVE, lab.expectedPersistedRouteCount);
        await assertLiveSentinelProjection(bmp, contexts, ACTIVE, 3);

        await lab.originateLocalRoutes();
        const localCount = lab.localRoutePlan.length;
        await waitForTotal(bmp, ACTIVE, lab.expectedPersistedRouteCount + localCount);
        const before = await bmp.instances(client);
        await lab.shutdownPeerBgp();
        const down = await waitForPeers(bmp, lab, BmpConst.BMP_SESSION_STATE.PEER_DOWN);
        for (const session of [down.ipv4Session, down.ipv6Session]) {
            assert.equal(session.peerDownReason, BmpConst.BMP_PEER_DOWN_REASON.REMOTE_SYSTEM_CLOSED_WITH_NOTIFICATION);
        }

        for (const state of [ACTIVE, STALE, ALL]) {
            await waitForTotal(bmp, state, state === STALE ? 0 : localCount);
            await checkViews(bmp, client, contexts, state, () => [0, 0, state === STALE ? 0 : 1]);
        }
        const after = await bmp.instances(client);
        for (const { family, routes } of lab.localRoutePlan) {
            const sample = await bmp.routes({
                afi: family.afi,
                safi: family.safi,
                scopeKind: 'loc-rib',
                prefixFilter: sampleFilter(family, routes[0]),
                routeState: ACTIVE
            });
            assert.equal(sample.total, 1, family.name + ' locally originated prefix');
            const { af, instance: initial } = contexts.find(context => context.family.key === family.key);
            const previous = before.find(item => item.addrFamilyType === af);
            assert.ok(initial.persistentOwnerKey, family.name + ' Loc-RIB identity');
            assert.equal(previous.persistentOwnerKey, initial.persistentOwnerKey);
            const instance = after.find(item => item.persistentOwnerKey === initial.persistentOwnerKey);
            assert.ok(instance, family.name + ' Loc-RIB instance');
            assert.equal(instance.instanceState, BmpConst.BMP_SESSION_STATE.PEER_UP);
            assert.equal(instance.isOnline, true);
            assert.deepEqual(instance.routeSummary, { active: 1, stale: 0, total: 1 });
            assert.ok(instance.routeScopes.length > 0);
            assert.deepEqual(
                instance.routeScopes.map(s => s.scopeState).sort(),
                previous.routeScopes.map(s => s.scopeState).sort()
            );
        }
        const status = await bmp.persistence();
        assert.equal(status.ready, true);
        assert.equal(status.journalMode, 'wal');
        assert.equal(status.invalidFrames, 0);
        assert.equal(status.droppedUpdates, 0);
        assert.equal(status.writeFailures, 0);
        console.log({
            families: contexts.length,
            sourceRoutes: lab.expectedSourceRouteCount,
            persistedRoutes: lab.expectedPersistedRouteCount,
            ingestMs
        });
    } catch (error) {
        const diag = { peer: await lab.getDiagnostics().catch(String) };
        if (started) {
            diag.persistence = await bmp.persistence().catch(String);
            diag.routes = await bmp.routes({ routeState: ALL }).catch(String);
        }
        await testInfo.attach('BMP diagnostics', {
            body: JSON.stringify(diag, null, 2),
            contentType: 'application/json'
        });
        throw error;
    } finally {
        try {
            await lab.cleanup();
        } finally {
            if (started) assert.equal((await setRunning(false)).running, false);
        }
    }
});
