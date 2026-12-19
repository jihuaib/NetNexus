import { bgpModule, bmpModule, bmpMonitors } from './routing';
import { createAppRouter, mainWindow, monitorWindow, syslogModule, syslogMonitor } from './shared';

const ToolMain = () => import('../view/tools/ToolMain.vue');
const StringGenerator = () => import('../view/tools/StringGenerator.vue');
const PacketParser = () => import('../view/tools/PacketParser.vue');
const PortMonitor = () => import('../view/tools/PortMonitor.vue');
const NetworkInfo = () => import('../view/tools/NetworkInfo.vue');
const TcpAoMac = () => import('../view/tools/TcpAoMac.vue');
const HttpApiTester = () => import('../view/tools/HttpApiTester.vue');
const TcpTool = () => import('../view/tools/TcpTool.vue');
const UdpTool = () => import('../view/tools/UdpTool.vue');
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
const GrpcMain = () => import('../view/grpc/GrpcMain.vue');
const GrpcProto = () => import('../view/grpc/GrpcProto.vue');
const GrpcWorkspace = () => import('../view/grpc/GrpcWorkspace.vue');
const GrpcMessageLog = () => import('../view/grpc/GrpcMessageLog.vue');
const ProcessResourceManager = () => import('../view/system/ProcessResourceManager.vue');

const routes = [
    {
        ...monitorWindow,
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
            syslogMonitor,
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
            ...bmpMonitors,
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
        ...mainWindow,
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
            bgpModule,
            bmpModule,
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
            syslogModule,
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

export default createAppRouter(routes);
