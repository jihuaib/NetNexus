const ToolMain = () => import('../view/tools/ToolMain.vue');
const StringGenerator = () => import('../view/tools/StringGenerator.vue');
const PacketParser = () => import('../view/tools/PacketParser.vue');
const PortMonitor = () => import('../view/tools/PortMonitor.vue');
const NetworkInfo = () => import('../view/tools/NetworkInfo.vue');
const TcpAoMac = () => import('../view/tools/TcpAoMac.vue');
const HttpApiTester = () => import('../view/tools/HttpApiTester.vue');
const TcpTool = () => import('../view/tools/TcpTool.vue');
const UdpTool = () => import('../view/tools/UdpTool.vue');

export const toolsModule = {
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
};
