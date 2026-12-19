import { createApp } from 'vue';
import { createRouter, createWebHashHistory } from 'vue-router';
import NetNexusUi, { initializeTheme } from 'netnexus-ui';
import 'netnexus-ui/reset.css';
import 'netnexus-ui/base.css';
import 'netnexus-ui/style.css';
import '../assets/styles/common.css';
import RustApp from './RustApp.vue';
import BmpSample from './BmpSample.vue';
import AppSettings from './AppSettings.vue';
import SyslogConfig from '../view/syslog/SyslogConfig.vue';
import SyslogMessageLog from '../view/syslog/SyslogMessageLog.vue';
import { createSession, monitorPath } from './session';

const routes = [
    { path: '/syslog/syslog-config', name: 'Syslog', component: SyslogConfig },
    { path: monitorPath, name: 'Syslog 消息监控', component: SyslogMessageLog },
    { path: '/bmp/sample', name: 'BMP 路由样例', component: BmpSample },
    { path: '/settings', name: '设置', component: AppSettings },
    { path: '/about', name: '关于', component: AppSettings },
    { path: '/:pathMatch(.*)*', redirect: '/syslog/syslog-config' }
];

// Consume the single-use bootstrap before the hash router sees it or stores it in history.
const params = new URLSearchParams(location.hash.slice(1));
let code = params.get('bootstrap');
if (params.has('bootstrap')) {
    const route = routes.find(item => item.path === params.get('route'));
    history.replaceState(null, '', '/#' + (route?.path || '/'));
}
initializeTheme();
const router = createRouter({ history: createWebHashHistory(), routes });
const session = createSession();
const app = createApp(RustApp);
app.use(NetNexusUi).use(router).provide('rustSession', session);
router.isReady().then(() => {
    app.mount('#app');
    session.start(code);
    code = null;
    params.delete('bootstrap');
});
