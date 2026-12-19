import { computed, ref, shallowRef } from 'vue';
import { isAppThemePreset, setThemePreset } from 'netnexus-ui/theme';
import { createBgpApi } from '../api/bgp';
import { installRoutingViews } from '../platform/routing';
import { createBmpApi } from '../api/bmp';
import { createProcessResourceApi } from '../api/processes';
import { createSettingsApi } from '../api/settings';
import { createSocketTools } from '../api/socketTools';
import { createTools } from '../api/tools';
import { createTransfers } from '../api/transfer';
import { createSyslog } from '../api/syslog';
import { bmpMonitorPath, processMonitorPath, openSyslogMonitor, signalStartupError } from '../platform/windows';
import { createHttpSession } from '../transport/session';
import { createEventStream } from '../transport/events';

export function createSession(router) {
    const status = shallowRef(null);
    const loading = ref(true);
    const loginError = ref('');
    const http = createHttpSession(expire);
    const settings = createSettingsApi(http.request);
    const bgp = createBgpApi(http.request);
    const bmp = createBmpApi(http.request);
    const routing = installRoutingViews(bgp, bmp, status);
    const monitorRevision = ref(0);
    const isProcessWindow = () => router.currentRoute.value.path === processMonitorPath;
    const isBmpWindow = () => router.currentRoute.value.path === bmpMonitorPath;
    let initialized = false;
    const syslog = createSyslog(http.request);
    const transfers = createTransfers(http.request);
    const sockets = createSocketTools(http.request);
    const tools = createTools(http.request);
    const events = createEventStream(http, {
        checkSession: settings.getStatus,
        async loadSnapshot() {
            if (isBmpWindow() || isProcessWindow()) return {};
            if (router.currentRoute.value.meta.monitorWindow) return { syslog: await syslog.getRuntime() };
            const [logs, speaker, collector, connections, ftp, tftp] = await Promise.all([
                syslog.getRuntime(),
                bgp.api.getRuntime(),
                bmp.api.getRuntime(),
                sockets.getRuntime(),
                transfers.ftp.getRuntime(),
                transfers.tftp.getRuntime()
            ]);
            return { syslog: logs, bgp: speaker, bmp: collector, sockets: connections, ftp, tftp };
        },
        onSnapshot(snapshot) {
            if (snapshot.sockets) sockets.resync(snapshot.sockets);
            if (snapshot.ftp) transfers.ftp.resync(snapshot.ftp);
            if (snapshot.tftp) transfers.tftp.resync(snapshot.tftp);
            if (snapshot.syslog) syslog.resync(snapshot.syslog);
            for (const protocol of ['bgp', 'bmp']) {
                if (snapshot[protocol])
                    routing.handleEvent({ type: protocol + ':runtimeChanged', data: snapshot[protocol] });
            }
            if (initialized && isBmpWindow()) monitorRevision.value++;
            initialized = true;
        },
        onEvent(frame, resync) {
            if (frame.type === 'syslog:event') syslog.handleEvent(frame, resync);
            else if (frame.type.startsWith('tools:')) sockets.handleEvent(frame);
            else if (frame.type === 'ftp:event') transfers.ftp.handleEvent(frame, resync);
            else if (frame.type === 'tftp:event') transfers.tftp.handleEvent(frame, resync);
            else routing.handleEvent(frame);
        }
    });

    function expire() {
        events.disconnect();
        status.value = null;
        syslog.reset();
        transfers.reset();
        tools.reset();
        sockets.reset();
        routing.reset();
        loginError.value = '会话已失效，请重新输入服务访问码。';
    }

    function connect() {
        initialized = false;
        // Resource metrics are polled. This monitor has no protocol subscription.
        if (isProcessWindow()) return events.disconnect();
        const route = router.currentRoute.value;
        const scope = isBmpWindow() ? 'bmp:' + route.query.clientKey : route.meta.monitorWindow ? 'monitor' : 'main';
        events.connect(scope);
    }

    async function start(code) {
        loading.value = true;
        loginError.value = '';
        try {
            if (!(await http.authenticate(code))) return;
            const [info, state, prefs] = await Promise.all([
                settings.getStatus(),
                isBmpWindow() || isProcessWindow() ? null : syslog.getRuntime(),
                settings.getPreferences()
            ]);
            if (isAppThemePreset(prefs.theme)) setThemePreset(prefs.theme);
            syslog.reset(state);
            status.value = info;
            connect();
        } catch (error) {
            loginError.value ||= error.message;
            signalStartupError();
        } finally {
            loading.value = false;
        }
    }

    return {
        status,
        runtime: syslog.runtime,
        online: events.online,
        connectionText: computed(() => (events.online.value ? '实时连接正常' : '连接中断，正在重连…')),
        loading,
        loginError,
        start,
        request: http.request,
        api: { ...syslog.api, openMonitor: () => openSyslogMonitor(status.value.mode) },
        settings,
        processes: createProcessResourceApi(http.request),
        transfers,
        tools,
        sockets,
        bmp,
        connect,
        monitorRevision,
        disconnect() {
            events.disconnect();
            routing.dispose();
            transfers.reset();
            sockets.reset();
            tools.reset();
        }
    };
}
