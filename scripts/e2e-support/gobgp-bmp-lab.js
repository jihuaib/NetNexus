const { lookup } = require('node:dns/promises');
const { setTimeout: delay } = require('node:timers/promises');
const { startGoBgpTool } = require('./gobgp-tool');

const DEFAULT_ROUTES_PER_FAMILY = 1024;
const MAX_ROUTES_PER_FAMILY = 16000;
const ROUTER_AS = 65000;
const PEER_AS = 65100;
const ROUTER_ID = '192.0.2.1';
const PEER_ROUTER_ID = '192.0.2.2';
const BMP_MONITOR_POLICIES = Object.freeze(['pre-policy', 'post-policy', 'loc-rib']);

const GOBGP_BMP_ADDRESS_FAMILIES = Object.freeze(
    [
        {
            key: 'ipv4-unicast',
            localPrefix: '198.51.100.0/25',
            name: 'IPv4 Unicast',
            afi: 1,
            safi: 1,
            transport: 'ipv4',
            routeKind: 'ipv4',
            prefixBlock: 0,
            scalable: true,
            liveWithdraw: true
        },
        {
            key: 'ipv6-unicast',
            localPrefix: '2001:db8:ffff:1::/64',
            name: 'IPv6 Unicast',
            afi: 2,
            safi: 1,
            transport: 'ipv6',
            routeKind: 'ipv6',
            prefixBlock: 1,
            scalable: true,
            liveWithdraw: true
        },
        {
            key: 'ipv4-multicast',
            localPrefix: '198.51.100.128/25',
            name: 'IPv4 Multicast',
            afi: 1,
            safi: 2,
            transport: 'ipv4',
            routeKind: 'default',
            scalable: false,
            liveWithdraw: true
        },
        {
            key: 'ipv6-multicast',
            localPrefix: '2001:db8:ffff:2::/64',
            name: 'IPv6 Multicast',
            afi: 2,
            safi: 2,
            transport: 'ipv6',
            routeKind: 'default',
            scalable: false,
            liveWithdraw: true
        },
        {
            key: 'vpnv4',
            localPrefix: '203.0.113.0/25',
            name: 'VPNv4',
            afi: 1,
            safi: 128,
            transport: 'ipv4',
            routeKind: 'vpnv4',
            prefixBlock: 128,
            rd: `${PEER_AS}:4`,
            labelBase: 16000,
            scalable: true,
            liveWithdraw: true
        },
        {
            key: 'vpnv6',
            localPrefix: '2001:db8:ffff:3::/64',
            name: 'VPNv6',
            afi: 2,
            safi: 128,
            transport: 'ipv6',
            routeKind: 'vpnv6',
            prefixBlock: 3,
            rd: `${PEER_AS}:6`,
            labelBase: 18000,
            scalable: true,
            liveWithdraw: true
        },
        {
            key: 'l2vpn-evpn',
            localPrefix: '203.0.113.128/25',
            name: 'L2VPN EVPN',
            afi: 25,
            safi: 70,
            transport: 'ipv4',
            routeKind: 'evpn',
            rd: `${PEER_AS}:70`,
            labelBase: 20000,
            scalable: true,
            liveWithdraw: true
        },
        {
            key: 'ipv4-srpolicy',
            name: 'IPv4 SR Policy',
            afi: 1,
            safi: 73,
            transport: 'ipv4',
            routeKind: 'sr-policy',
            localPrefix: '192.0.2.254/32',
            rt: `${ROUTER_ID}:0`,
            scalable: true,
            liveWithdraw: true
        },
        {
            key: 'ipv6-srpolicy',
            name: 'IPv6 SR Policy',
            afi: 2,
            safi: 73,
            transport: 'ipv6',
            routeKind: 'sr-policy',
            localPrefix: '2001:db8:ffff::fe/128',
            rt: `${ROUTER_ID}:0`,
            scalable: true,
            liveWithdraw: true
        },
        {
            key: 'ipv4-flowspec',
            name: 'IPv4 FlowSpec',
            afi: 1,
            safi: 133,
            transport: 'ipv4',
            routeKind: 'ipv4',
            prefixBlock: 64,
            localPrefix: '198.51.100.0/25',
            scalable: true,
            liveWithdraw: true
        },
        {
            key: 'ipv6-flowspec',
            name: 'IPv6 FlowSpec',
            afi: 2,
            safi: 133,
            transport: 'ipv6',
            routeKind: 'ipv6',
            prefixBlock: 7,
            localPrefix: '2001:db8:ffff:7::/64',
            scalable: true,
            liveWithdraw: true
        },
        {
            key: 'ls',
            name: 'BGP-LS',
            afi: 16388,
            safi: 71,
            transport: 'ipv4',
            routeKind: 'link-state',
            scalable: true,
            liveWithdraw: true
        }
    ].map(Object.freeze)
);

function positiveInteger(value, fallback, name, maximum) {
    const parsed = value === undefined || value === null || value === '' ? fallback : Number(value);
    if (!Number.isInteger(parsed) || parsed < 1 || parsed > maximum) {
        throw new Error(`${name} must be an integer between 1 and ${maximum}, got ${value}`);
    }
    return parsed;
}

function ipv4Prefix(secondOctetBase, index) {
    const secondOctet = secondOctetBase + Math.floor(index / 256);
    const thirdOctet = index % 256;
    return `10.${secondOctet}.${thirdOctet}.0/24`;
}

function ipv6Prefix(block, index) {
    return `2001:db8:${block.toString(16)}:${index.toString(16)}::/64`;
}

function ipv4Host(block, index) {
    const host = index + 1;
    return `${block}.${Math.floor(host / 256)}.${host % 256}/32`;
}

function makeRoute(family, index) {
    let prefix;
    switch (family.routeKind) {
        case 'ipv4':
        case 'vpnv4':
            prefix = ipv4Prefix(family.prefixBlock, index);
            break;
        case 'ipv6':
        case 'vpnv6':
            prefix = ipv6Prefix(family.prefixBlock, index);
            break;
        case 'evpn':
            // Exercise both IPv4 and IPv6 EVPN type 5 decoding.
            prefix = index === 0 ? ipv4Prefix(192, 0) : ipv6Prefix(5, index - 1);
            break;
        case 'default':
            prefix = family.transport === 'ipv4' ? '0.0.0.0/0' : '::/0';
            break;
        case 'sr-policy':
            prefix = family.afi === 1 ? ipv4Host('198.18', index) : `2001:db8:6::${(index + 1).toString(16)}/128`;
            break;
        case 'link-state':
            // Node and Link NLRIs are identified by their descriptors and have no IP prefix.
            if (index % 4 === 3) prefix = ipv6Prefix(8, index);
            else if (index % 4 === 2) prefix = ipv4Prefix(64, index);
            break;
        default:
            throw new Error(`Unsupported BMP route kind: ${family.routeKind}`);
    }
    return { index, prefix, label: family.labelBase === undefined ? undefined : family.labelBase + index };
}

function buildRoutePlan(routesPerFamily) {
    return GOBGP_BMP_ADDRESS_FAMILIES.map(family => ({
        family,
        routes: Array.from({ length: family.scalable ? routesPerFamily : 1 }, (_, index) => makeRoute(family, index))
    }));
}

class GoBgpBmpLab {
    constructor(options = {}) {
        this.collectorHost = options.collectorHost || process.env.BMP_COLLECTOR_HOST || '127.0.0.1';
        this.collectorPort = positiveInteger(options.collectorPort, undefined, 'BMP collector port', 65535);
        this.routesPerFamily = positiveInteger(
            options.routesPerFamily ?? process.env.GOBGP_BMP_ROUTES_PER_FAMILY,
            DEFAULT_ROUTES_PER_FAMILY,
            'GoBGP BMP routes per scalable family',
            MAX_ROUTES_PER_FAMILY
        );
        this.routerIp = this.peerIp = '127.0.0.1';
        this.routerIpv6 = this.peerIpv6 = '::1';
        this.routePlan = buildRoutePlan(this.routesPerFamily);
        this.localRoutePlan = GOBGP_BMP_ADDRESS_FAMILIES.map(family => ({
            family,
            routes: [
                {
                    index: MAX_ROUTES_PER_FAMILY,
                    prefix: family.localPrefix,
                    label: family.labelBase === undefined ? undefined : 60000
                }
            ]
        }));
        this.tool = null;
    }

    get expectedSourceRouteCount() {
        return this.routePlan.reduce((total, item) => total + item.routes.length, 0);
    }

    get expectedPersistedRouteCount() {
        return this.expectedSourceRouteCount * BMP_MONITOR_POLICIES.length;
    }

    get sentinelCount() {
        return this.routePlan.filter(item => item.family.liveWithdraw).length;
    }

    getFamilyPlan(key) {
        return this.routePlan.find(item => item.family.key === key) || null;
    }

    async start({ waitForCollector = true } = {}) {
        const { address } = await lookup(this.collectorHost);
        const config = {
            collectorAddress: address,
            collectorPort: this.collectorPort,
            routerId: ROUTER_ID,
            peerId: PEER_ROUTER_ID,
            routerAs: ROUTER_AS,
            peerAs: PEER_AS,
            families: GOBGP_BMP_ADDRESS_FAMILIES
        };
        try {
            this.tool = await startGoBgpTool('bmp-lab', [JSON.stringify(config)]);
            const deadline = Date.now() + 60000;
            let status = await this.getStatus();
            while (!status.ipv4Established || !status.ipv6Established || (waitForCollector && !status.bmpConnected)) {
                if (Date.now() >= deadline) throw new Error(`GoBGP lab readiness timeout: ${JSON.stringify(status)}`);
                await delay(200);
                status = await this.getStatus();
            }
            await this.applyRoutes('add');
            // AddPath finishes before the receiving GoBGP speaker has processed every UPDATE.
            const expected = this.expectedSourceRouteCount;
            const receiveDeadline = Date.now() + 60000;
            for (;;) {
                status = await this.getStatus();
                const received = Object.values(status.received).reduce((total, count) => total + count, 0);
                if (received === expected) break;
                if (Date.now() >= receiveDeadline) {
                    throw new Error(
                        `GoBGP received ${received}/${expected} routes: ${JSON.stringify(status.received)}`
                    );
                }
                await delay(200);
            }
        } catch (error) {
            await this.cleanup();
            throw error;
        }
    }

    async applyRoutes(action, plan = this.routePlan, sentinelsOnly = false) {
        for (const { family, routes } of plan) {
            if (sentinelsOnly && !family.liveWithdraw) continue;
            const count = sentinelsOnly ? 1 : routes.length;
            for (let offset = 0; offset < count; offset += 256) {
                await this.tool.request(
                    JSON.stringify({
                        action,
                        family: family.key,
                        routes: routes.slice(offset, Math.min(offset + 256, count))
                    })
                );
            }
        }
    }

    withdrawSentinels() {
        return this.applyRoutes('withdraw', this.routePlan, true);
    }

    restoreSentinels() {
        return this.applyRoutes('add', this.routePlan, true);
    }

    originateLocalRoutes() {
        return this.applyRoutes('add-local', this.localRoutePlan);
    }

    shutdownPeerBgp() {
        return this.tool.request('down');
    }

    getStatus() {
        return this.tool.request('status');
    }

    async getDiagnostics() {
        return this.tool ? JSON.stringify(await this.getStatus()) : 'GoBGP lab stopped';
    }

    async cleanup() {
        if (this.tool) {
            await this.tool.close();
            this.tool = null;
        }
    }
}

module.exports = {
    BMP_MONITOR_POLICIES,
    DEFAULT_ROUTES_PER_FAMILY,
    GOBGP_BMP_ADDRESS_FAMILIES,
    GoBgpBmpLab,
    MAX_ROUTES_PER_FAMILY,
    PEER_AS,
    PEER_ROUTER_ID,
    ROUTER_AS,
    ROUTER_ID,
    buildRoutePlan
};
