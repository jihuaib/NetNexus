const SnmpMain = () => import('../view/snmp/SnmpMain.vue');
const SnmpConfig = () => import('../view/snmp/SnmpConfig.vue');
const SnmpMibCompiler = () => import('../view/snmp/SnmpMib.vue');
const SnmpMibWorkspace = () => import('../view/snmp/SnmpMibWorkspace.vue');
const SnmpTrap = () => import('../view/snmp/SnmpTrap.vue');

export const snmpMonitor = {
    path: 'snmp-trap',
    name: 'SnmpTrapMonitor',
    component: SnmpTrap,
    meta: {
        monitorWindow: true,
        windowTitle: 'SNMP Trap 监控 - NetNexus',
        monitorTestId: 'snmp-monitor-shell'
    }
};

export const snmpModule = {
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
};
