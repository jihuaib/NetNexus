import { createApp } from 'vue';
import { createRouter, createWebHashHistory } from 'vue-router';
import NetNexusUi, { initializeTheme } from 'netnexus-ui';
import 'netnexus-ui/reset.css';
import 'netnexus-ui/base.css';
import 'netnexus-ui/style.css';
import '../assets/styles/common.css';
import AppShell from './AppShell.vue';
import BmpSample from '../view/bmp/BmpSample.vue';
import AppSettings from '../view/settings/AppSettings.vue';
import SyslogConfig from '../view/syslog/SyslogConfig.vue';
import SyslogMessageLog from '../view/syslog/SyslogMessageLog.vue';
import { consumeBootstrap, monitorPath } from '../platform/windows';
import { createSession } from './session';

const routes = [
    { path: '/syslog/syslog-config', name: 'Syslog', component: SyslogConfig },
    { path: monitorPath, name: 'Syslog 消息监控', component: SyslogMessageLog },
    { path: '/bmp/sample', name: 'BMP 路由样例', component: BmpSample },
    { path: '/settings', name: '设置', component: AppSettings },
    { path: '/about', name: '关于', component: AppSettings },
    { path: '/:pathMatch(.*)*', redirect: '/syslog/syslog-config' }
];

let code = consumeBootstrap(routes);
initializeTheme();
const router = createRouter({ history: createWebHashHistory(), routes });
const session = createSession(router);
const app = createApp(AppShell);
app.use(NetNexusUi).use(router).provide('rustSession', session);
router.isReady().then(() => {
    app.mount('#app');
    session.start(code);
    code = null;
});
