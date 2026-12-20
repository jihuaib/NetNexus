const YangMain = () => import('../view/yang/YangMain.vue');
const YangConnection = () => import('../view/yang/YangConnection.vue');
const YangModules = () => import('../view/yang/YangModules.vue');
const YangWorkspace = () => import('../view/yang/YangWorkspace.vue');
const NetconfEditConfigWindow = () => import('../view/yang/NetconfEditConfigWindow.vue');
const NetconfNotificationWindow = () => import('../view/yang/NetconfNotificationWindow.vue');

export const yangMonitors = [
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
];

export const yangModule = {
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
};
