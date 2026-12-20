// Counterpart of test/integration/bgp/vlan-peers.js. Only run via run.js.
const { test } = require('@playwright/test');
const { withServer } = require('../rust-e2e/isolated-server');
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { readFileSync, readlinkSync } = require('node:fs');
const path = require('node:path');
const { setTimeout: delay } = require('node:timers/promises');
const { startGoBgpTool } = require('../e2e-support/gobgp-tool');
const { BGP_ADDR_FAMILY } = require('../../electron/const/bgpConst');

const family = BGP_ADDR_FAMILY.IPV4_UNC;
const links = Array.from({ length: 10 }, (_, index) => ({
    vlanId: 101 + index,
    local: `10.77.${index + 1}.1`,
    remote: `10.77.${index + 1}.2`
}));
const prefixes = Array.from({ length: 100 }, (_, index) => `198.18.${index}.0/24`).sort();

function configureTrunks() {
    assert.equal(process.platform, 'linux', 'Run this test using scripts/rust-vlan/run.js on Linux');
    const outerNamespace = process.env.NETNEXUS_OUTER_NET_NS;
    assert(
        outerNamespace && outerNamespace !== readlinkSync('/proc/self/ns/net'),
        'Expected an isolated network namespace'
    );
    assert.equal(process.geteuid(), 0, 'Expected a mapped root user');
    assert.match(readFileSync('/proc/self/uid_map', 'utf8').trim(), /^0\s+\d+\s+1$/u);
    const init = process.env.NETNEXUS_INIT_NET_NS;
    const outerUser = process.env.NETNEXUS_OUTER_USER_NS;
    assert.match(outerNamespace, /^net:\[\d+\]$/u);
    assert.match(init, /^net:\[\d+\]$/u);
    assert.match(outerUser, /^user:\[\d+\]$/u);
    assert.notEqual(readlinkSync('/proc/self/ns/user'), outerUser, 'Expected a new user namespace');
    assert.notEqual(readlinkSync('/proc/self/ns/net'), init, 'Refusing to configure links in PID 1 network namespace');
    execFileSync('ip', ['link', 'set', 'lo', 'up']);
    execFileSync('ip', ['link', 'add', 'nn-trunk', 'type', 'veth', 'peer', 'name', 'go-trunk']);
    execFileSync('ip', ['link', 'set', 'nn-trunk', 'up']);
}

async function call(controller, method, config) {
    const result = await controller.call(method, config === undefined ? 'GET' : 'POST', config);
    assert.equal(result.status, 'success', `${method}: ${result.msg}`);
    return result.data;
}

// Require all sessions to be up in the same poll. The global best-path table
// alone cannot tell whether all ten neighbors sent a prefix.
async function waitForPeers(controller, gobgp, count) {
    const deadline = Date.now() + 30000;
    for (;;) {
        const local = (await call(controller, 'bgp/peers'))[family];
        const remote = await gobgp.request('snapshot');
        assert.equal(local.length, links.length);
        assert.equal(remote.length, links.length);
        const rows = links.map(({ vlanId, local: source, remote: destination }) => {
            const peer = local.find(item => item.peerIp === destination);
            const receiver = remote.find(item => item.peer === source);
            assert(peer && receiver, `Missing peer for VLAN ${vlanId}`);
            return {
                vlanId,
                source,
                destination,
                netnexus: peer.peerState,
                gobgp: receiver.state,
                received: receiver.received,
                accepted: receiver.accepted,
                adjRibIn: receiver.routes.length
            };
        });
        const down = rows.filter(row => row.netnexus !== 'Established' || row.gobgp !== 'ESTABLISHED');
        const pending = rows.filter(row => row.received !== count || row.accepted !== count || row.adjRibIn !== count);
        if (count && down.length) {
            console.table(rows);
            throw new Error(`BGP session dropped during advertisement on VLANs ${down.map(row => row.vlanId)}`);
        }
        if (!down.length && !pending.length) {
            console.table(rows);
            for (const { vlanId, source, destination } of rows) {
                const peer = local.find(item => item.peerIp === destination);
                const receiver = remote.find(item => item.peer === source);
                assert.equal(peer.localIp, source, `VLAN ${vlanId} NetNexus socket`);
                assert.equal(receiver.local, destination, `VLAN ${vlanId} GoBGP socket`);
                if (!count) continue;
                assert.deepEqual(
                    receiver.routes.map(route => route.prefix).sort(),
                    prefixes,
                    `VLAN ${vlanId} Adj-RIB-In`
                );
                for (const route of receiver.routes) {
                    assert.equal(route.asPath, '65001', `VLAN ${vlanId} ${route.prefix} AS_PATH`);
                    assert.equal(route.nextHop, source, `VLAN ${vlanId} ${route.prefix} NEXT_HOP`);
                }
            }
            return;
        }
        if (Date.now() >= deadline) {
            console.table(rows);
            const target = down.length ? 'Established' : `${count} accepted routes`;
            const ids = (down.length ? down : pending).map(row => row.vlanId).join(', ');
            throw new Error(`Timed out waiting for ${target} on VLANs ${ids}`);
        }
        await delay(200);
    }
}

test('Rust establishes 10 VLAN eBGP peers and GoBGP accepts all 100 IPv4 prefixes per peer', async ({ request }) => {
    configureTrunks();
    await withServer(request, async controller => {
        const { api } = controller;
        for (const { vlanId, local } of links) {
            await call(controller, 'tools/vlans', { parent: 'nn-trunk', vlanId, ipv4: `${local}/30` });
        }
        const bgpPort = 179;
        const previous = await api('bgp/config');
        const saved = await api(
            'bgp/config',
            'PUT',
            {
                ...previous.config,
                localAs: '65001',
                routerId: '192.0.2.1',
                addressFamily: [family],
                port: String(bgpPort)
            },
            previous.revision
        );
        const setRunning = running => api('bgp/runtime', 'PUT', { running, revision: saved.revision });
        let gobgp;
        try {
            assert.equal((await setRunning(true)).running, true);
            for (const { remote } of links) {
                await call(controller, 'bgp/peers/ipv4', { peerIp: remote, peerAs: 65002, addressFamily: [family] });
            }
            const setup = path.resolve(__dirname, '../e2e-support/gobgp/vlan-links.sh');
            const count = String(links.length);
            gobgp = await startGoBgpTool(
                'vlan-peers',
                ['-port', String(bgpPort), '-peers', count],
                ['unshare', '--net', 'bash', setup, String(process.pid), count]
            );
            await waitForPeers(controller, gobgp, 0);
            const { interfaces } = await call(controller, 'tools/vlans');
            for (const { vlanId, local } of links) {
                const link = interfaces.find(item => item.parent === 'nn-trunk' && item.vlanId === vlanId);
                assert(link?.isUp && link.addresses.includes(`${local}/30`), `VLAN ${vlanId} is missing or down`);
            }
            const result = await call(controller, 'bgp/routes/Ipv4/announce', {
                addressFamily: family,
                prefix: '198.18.0.0',
                mask: 24,
                count: prefixes.length
            });
            assert.equal(result.added, prefixes.length);
            assert.equal(result.total, prefixes.length);
            await waitForPeers(controller, gobgp, prefixes.length);
            console.log(
                '10/10 eBGP sessions established across VLANs 101–110. GoBGP accepted 100/100 IPv4 prefixes per peer.'
            );
        } finally {
            // Both anonymous namespaces and their links disappear when their last process exits.
            try {
                await gobgp?.close();
            } finally {
                assert.equal((await setRunning(false)).running, false);
            }
        }
    });
});
