import { shallowRef } from 'vue';
import { DHCP_SUB_EVT_TYPES } from '../const/dhcpConst';
import { NTP_SUB_EVT_TYPES } from '../const/ntpConst';
import { RADIUS_SUB_EVT_TYPES } from '../const/radiusConst';
import { HWTACACS_SUB_EVT_TYPES } from '../const/hwtacacsConst';
import EventBus from '../utils/eventBus';

const types = {
    dhcp: DHCP_SUB_EVT_TYPES,
    ntp: NTP_SUB_EVT_TYPES,
    radius: RADIUS_SUB_EVT_TYPES,
    hwtacacs: HWTACACS_SUB_EVT_TYPES
};

function createListener(request, protocol) {
    const runtime = shallowRef(null);
    const path = '/' + protocol;
    const events = types[protocol];
    let statusSeq = -1;
    const getRuntime = () => request(path + '/runtime');

    function apply(state) {
        const previous = runtime.value;
        if (state.seq < statusSeq || state.revision < previous?.revision) return;
        statusSeq = state.seq;
        // Preserve counters that arrived while a full snapshot was in flight.
        if (previous && previous.seq > state.seq) {
            for (const key of ['seq', 'requestCount', 'sessionCount', 'lastClient', 'lastRequestAt']) {
                if (previous[key] !== undefined) state[key] = previous[key];
            }
        }
        runtime.value = state;
    }

    return {
        runtime,
        getRuntime,
        reset() {
            statusSeq = -1;
            runtime.value = null;
        },
        getConfig: () => request(path + '/config'),
        saveConfig: (config, revision) => request(path + '/config', 'PUT', config, { 'If-Match': String(revision) }),
        async setRunning(running, revision) {
            const state = await request(path + '/runtime', 'PUT', { running, revision });
            apply(state);
            return state;
        },
        getLeaseList: () => request(path + '/leases'),
        release: (version, id) => request(path + '/leases', 'DELETE', { version, id }),
        getRequestList: () => request(path + '/requests'),
        clearRequestHistory: () => request(path + '/requests', 'DELETE'),
        getSessionList: () => request(path + '/sessions'),
        resync(state) {
            apply(state);
            EventBus.emit(protocol + ':resync');
        },
        handleEvent(frame, resync) {
            const event = frame.data?.data;
            if (!event || frame.data.status !== 'success') return;
            const previous = runtime.value;
            if (event.type === events.SERVER_STATUS) {
                // Fetch the revision too, even if the transition was made in another window.
                if (frame.seq > statusSeq) {
                    apply({ ...event.data, revision: previous?.revision, seq: frame.seq });
                }
                getRuntime()
                    .then(state => this.resync(state))
                    .catch(resync);
            } else if (
                previous &&
                frame.seq > previous.seq &&
                (event.stats || event.type === events.SESSION_UPDATED || event.type === events.HISTORY_CLEARED)
            ) {
                const stats = { ...event.stats };
                if (event.type === events.HISTORY_CLEARED) {
                    Object.assign(stats, { requestCount: 0, lastClient: '-', lastRequestAt: '-' });
                } else if (event.type === events.SESSION_UPDATED) {
                    stats.sessionCount = event.data.sessionCount;
                }
                runtime.value = { ...previous, ...stats, seq: frame.seq };
            }
            EventBus.emit(frame.type, frame.data);
        }
    };
}

export function createServices(request) {
    const protocols = Object.keys(types);
    const listeners = Object.fromEntries(protocols.map(name => [name, createListener(request, name)]));
    const byEvent = new Map(protocols.map(name => [name + ':event', listeners[name]]));
    return {
        listeners,
        snapshot: () => Promise.all(protocols.map(name => listeners[name].getRuntime())),
        resync(states) {
            protocols.forEach((name, index) => listeners[name].resync(states[index]));
        },
        handleEvent(frame, resync) {
            const listener = byEvent.get(frame.type);
            if (!listener) return false;
            listener.handleEvent(frame, resync);
            return true;
        },
        reset() {
            for (const listener of Object.values(listeners)) listener.reset();
        }
    };
}
