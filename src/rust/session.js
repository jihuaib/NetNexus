import { ref, shallowRef } from 'vue';
import { isAppThemePreset, setThemePreset } from 'netnexus-ui/theme';
import { SYSLOG_SUB_EVT_TYPES as types } from '../const/syslogConst';
import EventBus from '../utils/eventBus';

export const monitorPath = '/monitor/syslog-message-log';
const sessionKey = 'netnexus.session';
const success = data => ({ status: 'success', data });

export function createSession() {
    const status = shallowRef(null);
    const runtime = shallowRef(null);
    const online = ref(false);
    const loading = ref(true);
    const loginError = ref('');
    let token = '';
    let socket;
    let retryTimer;
    let backoff = 500;
    let revision;
    let snapshotSeq = -1;

    function disconnect() {
        clearTimeout(retryTimer);
        socket?.close();
        socket = null;
        online.value = false;
    }

    function expire() {
        disconnect();
        sessionStorage.removeItem(sessionKey);
        token = '';
        status.value = null;
        runtime.value = null;
        revision = undefined;
        loginError.value = '会话已失效，请重新输入服务访问码。';
    }

    async function request(path, method = 'GET', body, headers = {}) {
        const credential = token;
        const controller = new AbortController();
        const timer = setTimeout(() => controller.abort(), 10000);
        try {
            const response = await fetch('/api/v2' + path, {
                method,
                signal: controller.signal,
                cache: 'no-store',
                redirect: 'error',
                headers: {
                    ...(credential ? { Authorization: 'Bearer ' + credential } : {}),
                    ...(body ? { 'Content-Type': 'application/json' } : {}),
                    ...headers
                },
                body: JSON.stringify(body)
            });
            if (credential !== token) throw new Error('会话已切换');
            if (response.status === 401 && credential) expire();
            const result = await response.json();
            if (!response.ok || result.status !== 'success') {
                const error = new Error(result.msg || '请求失败（' + response.status + '）');
                error.status = response.status;
                throw error;
            }
            return result.data;
        } finally {
            clearTimeout(timer);
        }
    }

    function applySnapshot(state) {
        if (state.seq < snapshotSeq) return;
        snapshotSeq = state.seq;
        // A stats-only frame can overtake a full snapshot. It carries no listener or config state.
        const current = runtime.value;
        runtime.value = current?.seq > state.seq ? { ...state, stats: current.stats, seq: current.seq } : state;
    }

    // A fresh snapshot after subscribing covers events missed before the WebSocket opened.
    async function resync(connection) {
        const state = await request('/syslog/runtime');
        if (socket !== connection) return;
        applySnapshot(state);
        EventBus.emit('syslog:resync');
        online.value = true;
        backoff = 500;
    }

    function handleEvent(frame, connection) {
        if (frame.type === 'resync') {
            resync(connection).catch(() => connection.close());
            return;
        }
        if (frame.type !== 'syslog:event' || frame.data?.status !== 'success') return;
        const event = frame.data.data;
        const previous = runtime.value;
        if (event.type === types.SERVER_STATUS) {
            resync(connection).catch(() => connection.close());
        } else if (event.stats && previous && frame.seq > previous.seq) {
            runtime.value = { ...previous, stats: event.stats, seq: frame.seq };
        }
        EventBus.emit(frame.type, frame.data);
    }

    function connect() {
        disconnect();
        const url = new URL('/api/v2/events', location.origin);
        url.protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
        url.searchParams.set('scope', location.hash === '#' + monitorPath ? 'monitor' : 'main');
        const connection = new WebSocket(url, ['netnexus.v2', 'auth.' + token]);
        socket = connection;
        connection.onopen = () => resync(connection).catch(() => connection.close());
        connection.onmessage = e => {
            if (connection !== socket) return;
            try {
                handleEvent(JSON.parse(e.data), connection);
            } catch {
                connection.close();
            }
        };
        connection.onclose = () => {
            if (connection !== socket) return;
            online.value = false;
            // A browser does not expose HTTP 401 from a failed WS upgrade. Check via REST.
            retryTimer = setTimeout(async () => {
                try {
                    await request('/status');
                } catch {
                    if (!token) return;
                }
                if (connection === socket) connect();
            }, backoff);
            backoff = Math.min(10000, backoff * 2);
        };
    }

    async function start(code) {
        loading.value = true;
        loginError.value = '';
        try {
            if (code) {
                sessionStorage.removeItem(sessionKey);
                token = '';
                token = (await request('/session', 'POST', { code })).token;
                sessionStorage.setItem(sessionKey, token);
            } else {
                token = sessionStorage.getItem(sessionKey);
            }
            if (!token) return;
            const [info, state, prefs] = await Promise.all([
                request('/status'),
                request('/syslog/runtime'),
                request('/preferences')
            ]);
            if (isAppThemePreset(prefs.theme)) setThemePreset(prefs.theme);
            snapshotSeq = state.seq;
            runtime.value = state;
            status.value = info;
            connect();
        } catch (error) {
            loginError.value ||= error.message;
            window.dispatchEvent(new CustomEvent('netnexus:error', { detail: '无法登录或载入服务状态' }));
        } finally {
            loading.value = false;
        }
    }

    async function getSyslogConfig() {
        const saved = await request('/syslog/config');
        revision = saved.revision;
        return success(saved.config);
    }

    async function change(path, body, headers) {
        try {
            return await request(path, 'PUT', body, headers);
        } catch (error) {
            if (error.status === 409 || error.status === 412) {
                EventBus.emit('syslog:config-conflict');
            }
            throw error;
        }
    }

    async function setRunning(running) {
        const state = await change('/syslog/runtime', { running, revision });
        applySnapshot(state);
        return success(state.stats);
    }

    const api = {
        getSyslogConfig,
        async saveSyslogConfig(config) {
            const saved = await change('/syslog/config', config, { 'If-Match': String(revision) });
            revision = saved.revision;
            return success(saved.config);
        },
        startSyslog: () => setRunning(true),
        stopSyslog: () => setRunning(false),
        getMessageList: async params => success(await request('/syslog/messages?' + new URLSearchParams(params))),
        getMessageDetail: async id => success(await request('/syslog/messages/' + encodeURIComponent(id))),
        clearMessageHistory: async () => success(await request('/syslog/messages', 'DELETE')),
        openMonitor() {
            const opened = window.open('/#' + monitorPath, '_blank');
            // Tauri intercepts the request and creates its own managed WebView.
            if (!opened && status.value.mode !== 'desktop') throw new Error('请允许此站点打开监控窗口');
            return success(null);
        }
    };
    return { status, runtime, online, loading, loginError, start, request, api, connect, disconnect };
}
