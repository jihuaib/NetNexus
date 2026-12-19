import { createRouter, createWebHashHistory } from 'vue-router';
import store from '../store';

export const monitorWindow = {
    path: '/monitor',
    component: () => import('../view/MonitorWindow.vue'),
    meta: { monitorWindow: true }
};

export const mainWindow = {
    path: '/',
    component: () => import('../view/Main.vue'),
    name: 'Main',
    meta: { keepAlive: true }
};

export const processMonitor = {
    path: 'process-resource-manager',
    name: 'ProcessResourceManagerMonitor',
    component: () => import('../view/system/ProcessResourceManager.vue'),
    meta: {
        monitorWindow: true,
        windowTitle: '进程资源管理器 - NetNexus',
        monitorCompactTop: true,
        monitorTestId: 'process-resource-manager-shell'
    }
};

export const syslogMonitor = {
    path: 'syslog-message-log',
    name: 'SyslogMessageLogMonitor',
    component: () => import('../view/syslog/SyslogMessageLog.vue'),
    meta: {
        monitorWindow: true,
        windowTitle: 'Syslog 消息监控 - NetNexus',
        monitorTestId: 'syslog-monitor-shell'
    }
};

export const syslogModule = {
    path: '/syslog',
    name: 'SyslogMain',
    component: () => import('../view/syslog/SyslogMain.vue'),
    meta: { keepAlive: true },
    redirect: '/syslog/syslog-config',
    children: [
        {
            path: 'syslog-config',
            name: 'SyslogConfig',
            component: () => import('../view/syslog/SyslogConfig.vue'),
            meta: { keepAlive: true }
        },
        {
            path: 'syslog-message-log',
            redirect: '/syslog/syslog-config'
        }
    ]
};

export function createAppRouter(routes) {
    const router = createRouter({ history: createWebHashHistory(), routes });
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

    return router;
}
