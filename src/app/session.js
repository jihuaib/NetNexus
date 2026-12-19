import { computed, ref, shallowRef } from 'vue';
import { isAppThemePreset, setThemePreset } from 'netnexus-ui/theme';
import { createBmpApi } from '../api/bmp';
import { createSettingsApi } from '../api/settings';
import { createSyslog } from '../api/syslog';
import { monitorPath, openSyslogMonitor, signalStartupError } from '../platform/windows';
import { createHttpSession } from '../transport/session';
import { createEventStream } from '../transport/events';

export function createSession(router) {
    const status = shallowRef(null);
    const loading = ref(true);
    const loginError = ref('');
    const http = createHttpSession(expire);
    const settings = createSettingsApi(http.request);
    const bmp = createBmpApi(http.request);
    const syslog = createSyslog(http.request);
    const events = createEventStream(http, {
        checkSession: settings.getStatus,
        loadSnapshot: syslog.getRuntime,
        onSnapshot: syslog.resync,
        onEvent: syslog.handleEvent
    });

    function expire() {
        events.disconnect();
        status.value = null;
        syslog.reset();
        loginError.value = '会话已失效，请重新输入服务访问码。';
    }

    function connect() {
        events.connect(router.currentRoute.value.path === monitorPath ? 'monitor' : 'main');
    }

    async function start(code) {
        loading.value = true;
        loginError.value = '';
        try {
            if (!(await http.authenticate(code))) return;
            const [info, state, prefs] = await Promise.all([
                settings.getStatus(),
                syslog.getRuntime(),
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
        bmp,
        connect,
        disconnect: events.disconnect
    };
}
