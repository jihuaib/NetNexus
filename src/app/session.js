import { computed, ref, shallowRef } from 'vue';
import { isAppThemePreset, setThemePreset } from 'netnexus-ui/theme';
import { createBgpApi } from '../api/bgp';
import { installRoutingViews } from '../platform/routing';
import { createBmpApi } from '../api/bmp';
import { createRpkiApi } from '../api/rpki';
import { createProcessResourceApi } from '../api/processes';
import { createServices } from '../api/services';
import { createSettingsApi } from '../api/settings';
import { createSocketTools } from '../api/socketTools';
import { createTools } from '../api/tools';
import { createTransfers } from '../api/transfer';
import { installYang } from '../platform/yang';
import { createGrpc } from '../api/grpc';
import { createSnmp } from '../api/snmp';
import { createSyslog } from '../api/syslog';
import {
    grpcMonitorPath,
    snmpMonitorPath,
    bmpMonitorPath,
    processMonitorPath,
    openSyslogMonitor,
    signalStartupError
} from '../platform/windows';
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
    const rpki = createRpkiApi(http.request);
    const routing = installRoutingViews(bgp, bmp, status);
    const monitorRevision = ref(0);
    const isProcessWindow = () => router.currentRoute.value.path === processMonitorPath;
    const isGrpcWindow = () => router.currentRoute.value.path === grpcMonitorPath;
    const isSnmpWindow = () => router.currentRoute.value.path === snmpMonitorPath;
    const isBmpWindow = () => router.currentRoute.value.path === bmpMonitorPath;
    let initialized = false;
    const grpc = createGrpc(http.request, () => {
        if (isGrpcWindow() && status.value?.mode === 'server' && window.opener) window.close();
    });
    const snmp = createSnmp(http.request, () => {
        if (isSnmpWindow() && status.value?.mode === 'server' && window.opener) window.close();
    });
    const yang = installYang(http.request, status, router);
    const syslog = createSyslog(http.request);
    const services = createServices(http.request);
    const transfers = createTransfers(http.request);
    const sockets = createSocketTools(http.request);
    const tools = createTools(http.request);
    const events = createEventStream(http, {
        checkSession: settings.getStatus,
        async loadSnapshot() {
            if (isBmpWindow() || isProcessWindow()) return {};
            if (yang.isMonitor()) return { yang: await yang.snapshot() };
            if (isGrpcWindow()) return { grpc: await grpc.snapshot() };
            if (isSnmpWindow()) return { snmp: await snmp.getRuntime() };
            if (router.currentRoute.value.meta.monitorWindow) return { syslog: await syslog.getRuntime() };
            const [logs, speaker, collector, cache, connections, ftp, tftp, listeners, manager, workspace, grpcState] =
                await Promise.all([
                    syslog.getRuntime(),
                    bgp.api.getRuntime(),
                    bmp.api.getRuntime(),
                    rpki.getRuntime(),
                    sockets.getRuntime(),
                    transfers.ftp.getRuntime(),
                    transfers.tftp.getRuntime(),
                    services.snapshot(),
                    snmp.getRuntime(),
                    yang.snapshot(),
                    grpc.snapshot()
                ]);
            return {
                syslog: logs,
                bgp: speaker,
                bmp: collector,
                rpki: cache,
                sockets: connections,
                ftp,
                tftp,
                listeners,
                grpc: grpcState,
                yang: workspace,
                snmp: manager
            };
        },
        onSnapshot(snapshot) {
            if (snapshot.grpc) grpc.resync(snapshot.grpc);
            if (snapshot.yang) yang.resync(snapshot.yang);
            if (snapshot.snmp) snmp.resync(snapshot.snmp);
            if (snapshot.rpki) rpki.resync(snapshot.rpki);
            if (snapshot.listeners) services.resync(snapshot.listeners);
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
            if (frame.type === 'desktop:update') settings.applyUpdateProgress(frame.data);
            else if (frame.type.startsWith('yang:') || frame.type.startsWith('netconf:')) yang.handleEvent(frame);
            else if (frame.type === 'syslog:event') syslog.handleEvent(frame, resync);
            else if (frame.type.startsWith('grpc:')) grpc.handleEvent(frame);
            else if (frame.type === 'snmp:event') snmp.handleEvent(frame);
            else if (frame.type === 'rpki:event') rpki.handleEvent(frame, resync);
            else if (frame.type.startsWith('tools:')) sockets.handleEvent(frame);
            else if (frame.type === 'ftp:event') transfers.ftp.handleEvent(frame, resync);
            else if (frame.type === 'tftp:event') transfers.tftp.handleEvent(frame, resync);
            else if (!services.handleEvent(frame, resync)) routing.handleEvent(frame);
        }
    });

    function expire() {
        events.disconnect();
        settings.reset();
        status.value = null;
        grpc.reset();
        yang.reset();
        syslog.reset();
        snmp.reset();
        services.reset();
        transfers.reset();
        tools.reset();
        sockets.reset();
        routing.reset();
        rpki.reset();
        loginError.value = '会话已失效，请重新输入服务访问码。';
    }

    function connect() {
        initialized = false;
        // Resource metrics are polled. This monitor has no protocol subscription.
        if (isProcessWindow()) return events.disconnect();
        if (yang.isMonitor()) return events.connect(yang.scope());
        if (isGrpcWindow()) return events.connect('grpc-message-log');
        if (isSnmpWindow()) return events.connect('snmp-trap');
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
                isBmpWindow() || isProcessWindow() || isGrpcWindow() || isSnmpWindow() || yang.isMonitor()
                    ? null
                    : syslog.getRuntime(),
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
        services,
        grpc,
        snmp,
        tools,
        sockets,
        bmp,
        rpki,
        connect,
        monitorRevision,
        disconnect() {
            events.disconnect();
            settings.reset();
            grpc.reset();
            yang.reset();
            yang.dispose();
            routing.dispose();
            rpki.reset();
            services.reset();
            snmp.reset();
            transfers.reset();
            sockets.reset();
            tools.reset();
        }
    };
}
