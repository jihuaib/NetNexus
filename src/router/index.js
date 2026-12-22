import { createRouter, createWebHashHistory } from 'vue-router';
import store from '../store';

const Main = () => import('../view/Main.vue');
const ToolMain = () => import('../view/tools/ToolMain.vue');
const StringGenerator = () => import('../view/tools/StringGenerator.vue');
const PacketParser = () => import('../view/tools/PacketParser.vue');
const PortMonitor = () => import('../view/tools/PortMonitor.vue');
const NetworkInfo = () => import('../view/tools/NetworkInfo.vue');
const TcpAoMac = () => import('../view/tools/TcpAoMac.vue');
const HttpApiTester = () => import('../view/tools/HttpApiTester.vue');
const TcpTool = () => import('../view/tools/TcpTool.vue');
const UdpTool = () => import('../view/tools/UdpTool.vue');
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
const FtpMain = () => import('../view/ftp/FtpMain.vue');
const FtpConfig = () => import('../view/ftp/FtpConfig.vue');
const SnmpMain = () => import('../view/snmp/SnmpMain.vue');
const SnmpConfig = () => import('../view/snmp/SnmpConfig.vue');
const SnmpMibCompiler = () => import('../view/snmp/SnmpMib.vue');
const SnmpMibWorkspace = () => import('../view/snmp/SnmpMibWorkspace.vue');
const SnmpTrap = () => import('../view/snmp/SnmpTrap.vue');
const YangMain = () => import('../view/yang/YangMain.vue');
const YangConnection = () => import('../view/yang/YangConnection.vue');
const YangModules = () => import('../view/yang/YangModules.vue');
const YangWorkspace = () => import('../view/yang/YangWorkspace.vue');
const NetconfEditConfigWindow = () => import('../view/yang/NetconfEditConfigWindow.vue');
const NetconfNotificationWindow = () => import('../view/yang/NetconfNotificationWindow.vue');
const DhcpMain = () => import('../view/dhcp/DhcpMain.vue');
const DhcpConfig = () => import('../view/dhcp/DhcpConfig.vue');
const DhcpLeaseList = () => import('../view/dhcp/DhcpLeaseList.vue');
const LldpMain = () => import('../view/lldp/LldpMain.vue');
const LldpConfig = () => import('../view/lldp/LldpConfig.vue');
const LldpPrefixes = () => import('../view/lldp/LldpPrefixes.vue');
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
const TftpMain = () => import('../view/tftp/TftpMain.vue');
const TftpConfig = () => import('../view/tftp/TftpConfig.vue');
const TftpTransferLog = () => import('../view/tftp/TftpTransferLog.vue');
const SyslogMain = () => import('../view/syslog/SyslogMain.vue');
const SyslogConfig = () => import('../view/syslog/SyslogConfig.vue');
const SyslogMessageLog = () => import('../view/syslog/SyslogMessageLog.vue');
const GrpcMain = () => import('../view/grpc/GrpcMain.vue');
const GrpcProto = () => import('../view/grpc/GrpcProto.vue');
const GrpcWorkspace = () => import('../view/grpc/GrpcWorkspace.vue');
const GrpcMessageLog = () => import('../view/grpc/GrpcMessageLog.vue');
const MonitorWindow = () => import('../view/MonitorWindow.vue');
const ProcessResourceManager = () => import('../view/system/ProcessResourceManager.vue');

const routes = [
    {
        path: '/monitor',
        component: MonitorWindow,
        meta: { monitorWindow: true },
        children: [
            {
                path: 'process-resource-manager',
                name: 'ProcessResourceManagerMonitor',
                component: ProcessResourceManager,
                meta: {
                    monitorWindow: true,
                    windowTitle: '进程资源管理器 - NetNexus',
                    monitorCompactTop: true,
                    monitorTestId: 'process-resource-manager-shell'
                }
            },
            {
                path: 'syslog-message-log',
                name: 'SyslogMessageLogMonitor',
                component: SyslogMessageLog,
                meta: {
                    monitorWindow: true,
                    windowTitle: 'Syslog 消息监控 - NetNexus',
                    monitorTestId: 'syslog-monitor-shell'
                }
            },
            {
                path: 'grpc-message-log',
                name: 'GrpcMessageLogMonitor',
                component: GrpcMessageLog,
                meta: {
                    monitorWindow: true,
                    windowTitle: 'gRPC 消息监控 - NetNexus',
                    monitorTestId: 'grpc-monitor-shell'
                }
            },
            {
                path: 'snmp-trap',
                name: 'SnmpTrapMonitor',
                component: SnmpTrap,
                meta: {
                    monitorWindow: true,
                    windowTitle: 'SNMP Trap 监控 - NetNexus',
                    monitorTestId: 'snmp-monitor-shell'
                }
            },
            {
                path: 'lldp-prefixes',
                name: 'LldpPrefixesMonitor',
                component: LldpPrefixes,
                meta: {
                    monitorWindow: true,
                    windowTitle: 'LLDP 不可达前缀 - NetNexus',
                    monitorTestId: 'lldp-prefixes-monitor-shell'
                }
            },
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
            },
            {
                path: 'netconf-edit-config',
                name: 'NetconfEditConfigMonitor',
                component: NetconfEditConfigWindow,
                meta: {
                    monitorWindow: true,
                    windowTitle: 'NETCONF edit-config - NetNexus',
                    monitorCompactTop: true,
                    monitorTestId: 'netconf-edit-config-monitor-shell'
                }
            },
            {
                path: 'netconf-notifications',
                name: 'NetconfNotificationMonitor',
                component: NetconfNotificationWindow,
                meta: {
                    monitorWindow: true,
                    windowTitle: 'NETCONF Notifications - NetNexus',
                    monitorCompactTop: true,
                    monitorTestId: 'netconf-notification-monitor-shell'
                }
            }
        ]
    },
    {
        path: '/',
        component: Main,
        name: 'Main',
        meta: { keepAlive: true },
        children: [
            { path: '/', redirect: '/tools' },
            {
                path: '/tools',
                component: ToolMain,
                name: 'ToolMain',
                meta: { keepAlive: true },
                redirect: '/tools/string-generator',
                children: [
                    {
                        path: 'string-generator',
                        name: 'StringGenerator',
                        component: StringGenerator,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'packet-parser',
                        name: 'PacketParser',
                        component: PacketParser,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'port-monitor',
                        name: 'PortMonitor',
                        component: PortMonitor,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'network-info',
                        name: 'NetworkInfo',
                        component: NetworkInfo,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'tcp-ao-mac',
                        name: 'TcpAoMac',
                        component: TcpAoMac,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'http-api-tester',
                        name: 'HttpApiTester',
                        component: HttpApiTester,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'tcp-tool',
                        name: 'TcpTool',
                        component: TcpTool,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'udp-tool',
                        name: 'UdpTool',
                        component: UdpTool,
                        meta: { keepAlive: true }
                    }
                ]
            },
            {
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
            },
            {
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
            },
            {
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
            },
            {
                path: '/ftp',
                name: 'FtpMain',
                component: FtpMain,
                meta: { keepAlive: true },
                redirect: '/ftp/ftp-config',
                children: [
                    {
                        path: 'ftp-config',
                        name: 'FtpConfig',
                        component: FtpConfig,
                        meta: { keepAlive: true }
                    }
                ]
            },
            {
                path: '/snmp',
                name: 'SnmpMain',
                component: SnmpMain,
                meta: { keepAlive: true },
                redirect: '/snmp/snmp-config',
                children: [
                    {
                        path: 'snmp-config',
                        name: 'SnmpConfig',
                        component: SnmpConfig,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'snmp-mib-compile',
                        name: 'SnmpMibCompiler',
                        component: SnmpMibCompiler,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'snmp-mib',
                        name: 'SnmpMibWorkspace',
                        component: SnmpMibWorkspace,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'snmp-trap',
                        redirect: '/snmp/snmp-mib'
                    }
                ]
            },
            {
                path: '/yang',
                name: 'YangMain',
                component: YangMain,
                meta: { keepAlive: true },
                redirect: '/yang/yang-connection',
                children: [
                    {
                        path: 'yang-connection',
                        name: 'YangConnection',
                        component: YangConnection,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'yang-modules',
                        name: 'YangModules',
                        component: YangModules,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'yang-workspace',
                        name: 'YangWorkspace',
                        component: YangWorkspace,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'yang-operations',
                        name: 'YangOperations',
                        redirect: '/yang/yang-workspace'
                    }
                ]
            },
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
                path: '/lldp',
                name: 'LldpMain',
                component: LldpMain,
                meta: { keepAlive: true },
                redirect: '/lldp/lldp-config',
                children: [
                    {
                        path: 'lldp-config',
                        name: 'LldpConfig',
                        component: LldpConfig,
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
            },
            {
                path: '/tftp',
                name: 'TftpMain',
                component: TftpMain,
                meta: { keepAlive: true },
                redirect: '/tftp/tftp-config',
                children: [
                    {
                        path: 'tftp-config',
                        name: 'TftpConfig',
                        component: TftpConfig,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'tftp-transfer-log',
                        name: 'TftpTransferLog',
                        component: TftpTransferLog,
                        meta: { keepAlive: true }
                    }
                ]
            },
            {
                path: '/syslog',
                name: 'SyslogMain',
                component: SyslogMain,
                meta: { keepAlive: true },
                redirect: '/syslog/syslog-config',
                children: [
                    {
                        path: 'syslog-config',
                        name: 'SyslogConfig',
                        component: SyslogConfig,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'syslog-message-log',
                        redirect: '/syslog/syslog-config'
                    }
                ]
            },
            {
                path: '/grpc',
                name: 'GrpcMain',
                component: GrpcMain,
                meta: { keepAlive: true },
                redirect: '/grpc/grpc-proto',
                children: [
                    {
                        path: 'grpc-proto',
                        name: 'GrpcProto',
                        component: GrpcProto,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'grpc-workspace',
                        name: 'GrpcWorkspace',
                        component: GrpcWorkspace,
                        meta: { keepAlive: true }
                    },
                    {
                        path: 'grpc-server',
                        redirect: '/grpc/grpc-workspace'
                    },
                    {
                        path: 'grpc-client',
                        redirect: '/grpc/grpc-workspace'
                    }
                ]
            }
        ]
    }
];

const router = createRouter({
    history: createWebHashHistory(),
    routes
});

router.beforeEach((to, _from, next) => {
    if (to.name && to.meta && to.meta.keepAlive) {
        store.dispatch('addCachedView', to);
        let matched = to.matched;
        matched.forEach(record => {
            if (record.name && record.meta.keepAlive) {
                store.dispatch('addCachedView', record);
            }
        });
    }
    next();
});

export default router;
