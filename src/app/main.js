import { grpcModule, grpcMonitor } from '../router/grpc';
import { yangModule, yangMonitors } from '../router/yang';
import { snmpModule, snmpMonitor } from '../router/snmp';
import { serviceModules } from '../router/services';
import { createApp, nextTick } from 'vue';
import NetNexusUi, { initializeTheme } from 'netnexus-ui';
import 'netnexus-ui/reset.css';
import 'netnexus-ui/base.css';
import 'netnexus-ui/style.css';
import '../assets/styles/common.css';
import App from '../App.vue';
import store from '../store';
import {
    createAppRouter,
    mainWindow,
    monitorWindow,
    processMonitor,
    syslogModule,
    syslogMonitor
} from '../router/shared';
import { consumeBootstrap, signalReadyAfterPaint, signalStartupError } from '../platform/windows';
import { bgpModule, bmpModule, bmpMonitors, rpkiModule } from '../router/routing';
import { toolsModule } from '../router/tools';
import { ftpModule, tftpModule } from '../router/transfer';
import { createSession } from './session';

async function mountApp() {
    const code = consumeBootstrap();
    initializeTheme();
    const router = createAppRouter([
        {
            ...monitorWindow,
            children: [processMonitor, syslogMonitor, grpcMonitor, snmpMonitor, ...bmpMonitors, ...yangMonitors]
        },
        {
            ...mainWindow,
            children: [
                { path: '/', redirect: '/syslog' },
                toolsModule,
                syslogModule,
                ftpModule,
                snmpModule,
                grpcModule,
                yangModule,
                tftpModule,
                ...serviceModules,
                bgpModule,
                {
                    ...bmpModule,
                    children: [
                        ...bmpModule.children,
                        {
                            path: 'sample',
                            name: 'BmpSample',
                            component: () => import('../view/bmp/BmpSample.vue'),
                            meta: { keepAlive: true }
                        }
                    ]
                },
                rpkiModule,
                { path: '/settings', component: () => import('../view/settings/AppSettings.vue') },
                { path: '/about', component: () => import('../view/settings/AppSettings.vue') }
            ]
        },
        { path: '/:pathMatch(.*)*', redirect: '/syslog' }
    ]);
    const session = createSession(router);
    router.afterEach((to, from) => {
        if (!to.meta.monitorWindow) document.title = 'NetNexus';
        if (
            session.status.value &&
            (to.meta.monitorWindow !== from.meta.monitorWindow ||
                (to.meta.monitorWindow && (to.path !== from.path || to.query.clientKey !== from.query.clientKey)))
        )
            session.connect();
    });
    const app = createApp(App);
    app.use(NetNexusUi).use(router).use(store).provide('rustSession', session);
    app.onUnmount(session.disconnect);
    await router.isReady();
    app.mount('#app');
    await session.start(code);
    if (session.status.value?.mode === 'desktop') {
        await nextTick();
        signalReadyAfterPaint();
    }
}

mountApp().catch(error => {
    console.error('主窗口初始化失败', error);
    signalStartupError();
});
