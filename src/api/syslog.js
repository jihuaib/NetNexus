import { NO_EVENT_SEQUENCE } from '../transport/events';
import { isRevisionConflict } from '../transport/session';
import { shallowRef } from 'vue';
import { SYSLOG_SUB_EVT_TYPES as types } from '../const/syslogConst';
import EventBus from '../utils/eventBus';

// Preserve the response shape consumed by the shared Electron and Rust views.
const success = data => ({ status: 'success', data });

export function createSyslog(request) {
    const runtime = shallowRef(null);
    let revision;
    let snapshotSeq = NO_EVENT_SEQUENCE;

    function reset(state = null) {
        revision = undefined;
        snapshotSeq = state?.seq ?? NO_EVENT_SEQUENCE;
        runtime.value = state;
    }

    const getRuntime = () => request('/syslog/runtime');

    function applySnapshot(state) {
        if (state.seq < snapshotSeq) return;
        snapshotSeq = state.seq;
        // A stats-only frame can overtake a full snapshot. It carries no listener or config state.
        const current = runtime.value;
        runtime.value = current?.seq > state.seq ? { ...state, stats: current.stats, seq: current.seq } : state;
    }

    function resync(state) {
        applySnapshot(state);
        EventBus.emit('syslog:resync');
    }

    function handleEvent(frame, refresh) {
        if (frame.type !== 'syslog:event' || frame.data?.status !== 'success') return;
        const event = frame.data.data;
        const previous = runtime.value;
        if (event.type === types.SERVER_STATUS) {
            refresh();
        } else if (event.stats && previous && frame.seq > previous.seq) {
            runtime.value = { ...previous, stats: event.stats, seq: frame.seq };
        }
        EventBus.emit(frame.type, frame.data);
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
            if (isRevisionConflict(error)) {
                EventBus.emit('syslog:config-conflict');
            }
            throw error;
        }
    }

    async function setRunning(running) {
        const state = await change('/syslog/runtime', { running, revision });
        applySnapshot(state);
        const response = success(state.stats);
        if (!running) response.msg = 'Syslog服务器已停止';
        return response;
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
        clearMessageHistory: async () => success(await request('/syslog/messages', 'DELETE'))
    };

    return { api, runtime, reset, getRuntime, resync, handleEvent };
}
