const DhcpMain = () => import('../view/dhcp/DhcpMain.vue');
const DhcpConfig = () => import('../view/dhcp/DhcpConfig.vue');
const DhcpLeaseList = () => import('../view/dhcp/DhcpLeaseList.vue');
const NtpMain = () => import('../view/ntp/NtpMain.vue');
const NtpConfig = () => import('../view/ntp/NtpConfig.vue');
const NtpRequestLog = () => import('../view/ntp/NtpRequestLog.vue');
const RadiusMain = () => import('../view/radius/RadiusMain.vue');
const RadiusConfig = () => import('../view/radius/RadiusConfig.vue');
const RadiusRequestLog = () => import('../view/radius/RadiusRequestLog.vue');
const RadiusSession = () => import('../view/radius/RadiusSession.vue');
const HwtacacsMain = () => import('../view/hwtacacs/HwtacacsMain.vue');
const HwtacacsConfig = () => import('../view/hwtacacs/HwtacacsConfig.vue');
const HwtacacsRequestLog = () => import('../view/hwtacacs/HwtacacsRequestLog.vue');
const HwtacacsSession = () => import('../view/hwtacacs/HwtacacsSession.vue');

export const serviceModules = [
    {
        path: '/dhcp',
        name: 'DhcpMain',
        component: DhcpMain,
        meta: { keepAlive: true },
        redirect: '/dhcp/dhcp-config',
        children: [
            {
                path: 'dhcp-config',
                name: 'DhcpConfig',
                component: DhcpConfig,
                meta: { keepAlive: true }
            },
            {
                path: 'dhcp-lease',
                name: 'DhcpLeaseList',
                component: DhcpLeaseList,
                meta: { keepAlive: true }
            }
        ]
    },
    {
        path: '/ntp',
        name: 'NtpMain',
        component: NtpMain,
        meta: { keepAlive: true },
        redirect: '/ntp/ntp-config',
        children: [
            {
                path: 'ntp-config',
                name: 'NtpConfig',
                component: NtpConfig,
                meta: { keepAlive: true }
            },
            {
                path: 'ntp-request-log',
                name: 'NtpRequestLog',
                component: NtpRequestLog,
                meta: { keepAlive: true }
            }
        ]
    },
    {
        path: '/radius',
        name: 'RadiusMain',
        component: RadiusMain,
        meta: { keepAlive: true },
        redirect: '/radius/radius-config',
        children: [
            {
                path: 'radius-config',
                name: 'RadiusConfig',
                component: RadiusConfig,
                meta: { keepAlive: true }
            },
            {
                path: 'radius-request-log',
                name: 'RadiusRequestLog',
                component: RadiusRequestLog,
                meta: { keepAlive: true }
            },
            {
                path: 'radius-session',
                name: 'RadiusSession',
                component: RadiusSession,
                meta: { keepAlive: true }
            }
        ]
    },
    {
        path: '/hwtacacs',
        name: 'HwtacacsMain',
        component: HwtacacsMain,
        meta: { keepAlive: true },
        redirect: '/hwtacacs/hwtacacs-config',
        children: [
            {
                path: 'hwtacacs-config',
                name: 'HwtacacsConfig',
                component: HwtacacsConfig,
                meta: { keepAlive: true }
            },
            {
                path: 'hwtacacs-request-log',
                name: 'HwtacacsRequestLog',
                component: HwtacacsRequestLog,
                meta: { keepAlive: true }
            },
            {
                path: 'hwtacacs-session',
                name: 'HwtacacsSession',
                component: HwtacacsSession,
                meta: { keepAlive: true }
            }
        ]
    }
];
