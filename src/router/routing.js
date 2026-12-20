const BgpMain = () => import('../view/bgp/BgpMain.vue');
const BgpConfig = () => import('../view/bgp/BgpConfig.vue');
const BgpPeerConfig = () => import('../view/bgp/BgpPeerConfig.vue');
const RouteIpv4 = () => import('../view/bgp/RouteIpv4.vue');
const RouteIpv4Label = () => import('../view/bgp/RouteIpv4Label.vue');
const RouteIpv6 = () => import('../view/bgp/RouteIpv6.vue');
const RouteVpnv4 = () => import('../view/bgp/RouteVpnv4.vue');
const RouteVpnv6 = () => import('../view/bgp/RouteVpnv6.vue');
const RouteEvpn = () => import('../view/bgp/RouteEvpn.vue');
const RouteLinkState = () => import('../view/bgp/RouteLinkState.vue');
const RouteLinkStateVpn = () => import('../view/bgp/RouteLinkStateVpn.vue');
const RouteIpv4Multicast = () => import('../view/bgp/RouteIpv4Multicast.vue');
const RouteIpv4Unreachability = () => import('../view/bgp/RouteIpv4Unreachability.vue');
const RouteIpv6Multicast = () => import('../view/bgp/RouteIpv6Multicast.vue');
const RouteIpv6Unreachability = () => import('../view/bgp/RouteIpv6Unreachability.vue');
const RouteIpv4Mdt = () => import('../view/bgp/RouteIpv4Mdt.vue');
const RouteIpv4Mvpn = () => import('../view/bgp/RouteIpv4Mvpn.vue');
const RouteIpv6Mvpn = () => import('../view/bgp/RouteIpv6Mvpn.vue');
const RouteIpv4Qp = () => import('../view/bgp/RouteIpv4Qp.vue');
const RouteIpv4SrPolicy = () => import('../view/bgp/RouteIpv4SrPolicy.vue');
const RouteIpv6SrPolicy = () => import('../view/bgp/RouteIpv6SrPolicy.vue');
const RouteIpv6Qp = () => import('../view/bgp/RouteIpv6Qp.vue');
const BmpMain = () => import('../view/bmp/BmpMain.vue');
const BmpConfig = () => import('../view/bmp/BmpConfig.vue');
const BgpRouteAssurance = () => import('../view/bmp/BgpRouteAssurance.vue');
const BgpRouteLens = () => import('../view/bmp/BgpRouteLens.vue');
const BmpClientMonitor = () => import('../view/bmp/BmpClientMonitor.vue');

const RpkiMain = () => import('../view/rpki/RpkiMain.vue');
const RpkiConfig = () => import('../view/rpki/RpkiConfig.vue');
const RpkiRoaConfig = () => import('../view/rpki/RpkiRoaConfig.vue');
const RpkiRouterKeyConfig = () => import('../view/rpki/RpkiRouterKeyConfig.vue');
const RpkiAspaConfig = () => import('../view/rpki/RpkiAspaConfig.vue');

export const bmpMonitors = [
    {
        path: 'bmp-client',
        name: 'BmpClientMonitor',
        component: BmpClientMonitor,
        meta: {
            monitorWindow: true,
            windowTitle: 'BMP Client 监控 - NetNexus',
            monitorCompactTop: true,
            monitorTestId: 'bmp-client-monitor-shell'
        }
    },
    {
        path: 'bmp-session',
        redirect: to => ({
            name: 'BmpClientMonitor',
            query: { ...to.query, view: 'session' }
        })
    },
    {
        path: 'bmp-loc-rib',
        redirect: to => ({
            name: 'BmpClientMonitor',
            query: { ...to.query, view: 'loc-rib' }
        })
    }
];

export const bgpModule = {
    path: '/bgp',
    component: BgpMain,
    name: 'BgpMain',
    meta: { keepAlive: true },
    redirect: '/bgp/bgp-config',
    children: [
        {
            path: 'bgp-config',
            name: 'BgpConfig',
            component: BgpConfig,
            meta: { keepAlive: true }
        },
        {
            path: 'bgp-peer-config',
            name: 'BgpPeerConfig',
            component: BgpPeerConfig,
            meta: { keepAlive: true }
        },
        {
            path: 'route-ipv4',
            name: 'RouteIpv4',
            component: RouteIpv4,
            meta: { keepAlive: true }
        },
        {
            path: 'route-ipv4-label',
            name: 'RouteIpv4Label',
            component: RouteIpv4Label,
            meta: { keepAlive: true }
        },
        {
            path: 'route-ipv6',
            name: 'RouteIpv6',
            component: RouteIpv6,
            meta: { keepAlive: true }
        },
        { path: 'route-mvpn', redirect: { name: 'RouteIpv4Mvpn' } },
        {
            path: 'route-ipv4-multicast',
            name: 'RouteIpv4Multicast',
            component: RouteIpv4Multicast,
            meta: { keepAlive: true }
        },
        {
            path: 'route-ipv4-unreachability',
            name: 'RouteIpv4Unreachability',
            component: RouteIpv4Unreachability,
            meta: { keepAlive: true }
        },
        {
            path: 'route-ipv6-multicast',
            name: 'RouteIpv6Multicast',
            component: RouteIpv6Multicast,
            meta: { keepAlive: true }
        },
        {
            path: 'route-ipv6-unreachability',
            name: 'RouteIpv6Unreachability',
            component: RouteIpv6Unreachability,
            meta: { keepAlive: true }
        },
        {
            path: 'route-ipv4-mdt',
            name: 'RouteIpv4Mdt',
            component: RouteIpv4Mdt,
            meta: { keepAlive: true }
        },
        {
            path: 'route-ipv4-mvpn',
            name: 'RouteIpv4Mvpn',
            component: RouteIpv4Mvpn,
            meta: { keepAlive: true }
        },
        {
            path: 'route-ipv6-mvpn',
            name: 'RouteIpv6Mvpn',
            component: RouteIpv6Mvpn,
            meta: { keepAlive: true }
        },
        {
            path: 'route-vpnv4',
            name: 'RouteVpnv4',
            component: RouteVpnv4,
            meta: { keepAlive: true }
        },
        {
            path: 'route-vpnv6',
            name: 'RouteVpnv6',
            component: RouteVpnv6,
            meta: { keepAlive: true }
        },
        {
            path: 'route-evpn',
            name: 'RouteEvpn',
            component: RouteEvpn,
            meta: { keepAlive: true }
        },
        {
            path: 'route-link-state',
            name: 'RouteLinkState',
            component: RouteLinkState,
            meta: { keepAlive: true }
        },
        {
            path: 'route-link-state-vpn',
            name: 'RouteLinkStateVpn',
            component: RouteLinkStateVpn,
            meta: { keepAlive: true }
        },
        {
            path: 'route-ipv4-qp',
            name: 'RouteIpv4Qp',
            component: RouteIpv4Qp,
            meta: { keepAlive: true }
        },
        {
            path: 'route-ipv4-sr-policy',
            name: 'RouteIpv4SrPolicy',
            component: RouteIpv4SrPolicy,
            meta: { keepAlive: true }
        },
        {
            path: 'route-ipv6-sr-policy',
            name: 'RouteIpv6SrPolicy',
            component: RouteIpv6SrPolicy,
            meta: { keepAlive: true }
        },
        {
            path: 'route-ipv6-qp',
            name: 'RouteIpv6Qp',
            component: RouteIpv6Qp,
            meta: { keepAlive: true }
        }
    ]
};

export const bmpModule = {
    path: '/bmp',
    name: 'BmpMain',
    component: BmpMain,
    meta: { keepAlive: true },
    redirect: '/bmp/bmp-config',
    children: [
        {
            path: 'bmp-config',
            name: 'BmpConfig',
            component: BmpConfig,
            meta: { keepAlive: true }
        },
        {
            path: 'bgp-session',
            redirect: '/bmp/bmp-config'
        },
        {
            path: 'route-assurance',
            name: 'BgpRouteAssurance',
            component: BgpRouteAssurance,
            meta: { keepAlive: true }
        },
        {
            path: 'route-lens',
            name: 'BgpRouteLens',
            component: BgpRouteLens,
            meta: { keepAlive: true }
        },
        {
            path: 'bgp-loc-rib',
            redirect: '/bmp/bmp-config'
        },
        {
            path: 'bgp-session-statis-report',
            redirect: '/bmp/bmp-config'
        },
        {
            path: 'bgp-loc-rib-statis-report',
            redirect: '/bmp/bmp-config'
        }
    ]
};

export const rpkiModule = {
    path: '/rpki',
    name: 'RpkiMain',
    component: RpkiMain,
    meta: { keepAlive: true },
    redirect: '/rpki/rpki-config',
    children: [
        {
            path: 'rpki-config',
            name: 'RpkiConfig',
            component: RpkiConfig,
            meta: { keepAlive: true }
        },
        {
            path: 'rpki-roa-config',
            name: 'RpkiRoaConfig',
            component: RpkiRoaConfig,
            meta: { keepAlive: true }
        },
        {
            path: 'rpki-router-key-config',
            name: 'RpkiRouterKeyConfig',
            component: RpkiRouterKeyConfig,
            meta: { keepAlive: true }
        },
        {
            path: 'rpki-aspa-config',
            name: 'RpkiAspaConfig',
            component: RpkiAspaConfig,
            meta: { keepAlive: true }
        }
    ]
};
