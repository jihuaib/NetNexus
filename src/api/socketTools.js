import { NO_EVENT_SEQUENCE } from '../transport/events';
import { TCP_TOOL_EVT_TYPES, UDP_TOOL_EVT_TYPES } from '../const/toolsConst';
import EventBus from '../utils/eventBus';

const types = { tcp: TCP_TOOL_EVT_TYPES, udp: UDP_TOOL_EVT_TYPES };

export function createSocketTools(request) {
    const current = { tcp: null, udp: null };
    const cursors = { tcp: NO_EVENT_SEQUENCE, udp: NO_EVENT_SEQUENCE };
    const getRuntime = () => request('/tools/sockets');

    // HTTP and WS delivery can race, including a greeting or error from a fast peer.
    function apply(protocol, state, seq) {
        if (seq <= cursors[protocol]) return;
        cursors[protocol] = seq;
        const previous = current[protocol];
        if (previous && previous.id === state?.id) {
            state.bytesSent = Math.max(previous.bytesSent, state.bytesSent);
            state.bytesReceived = Math.max(previous.bytesReceived, state.bytesReceived);
        }
        current[protocol] = state;
        EventBus.emit(types[protocol].STATE_CHANGE, state);
    }

    function resync(snapshot) {
        for (const protocol of Object.keys(types)) {
            const state = snapshot[protocol];
            apply(protocol, state, state?.seq ?? snapshot[`${protocol}Seq`] ?? snapshot.seq);
        }
    }

    function handleEvent({ type, data, seq }) {
        for (const [protocol, events] of Object.entries(types)) {
            if (type === events.STATE_CHANGE) {
                apply(protocol, data, seq);
            } else if (type === events.DATA && current[protocol]?.id === data.id) {
                // A payload can precede the reconnect snapshot and carries no connection state.
                // Advancing the state cursor here could leave a newly connected socket pending.
                const state = current[protocol];
                state.bytesReceived = Math.max(state.bytesReceived, data.totalReceived);
                EventBus.emit(type, data);
            }
        }
    }

    const post = (path, body) => request('/tools/' + path, 'POST', body);

    async function open(protocol, path, body) {
        const state = await post(path, body);
        apply(protocol, state, state.seq);
        return state;
    }

    async function send(protocol, body) {
        const result = await post(protocol + '/send', body);
        const state = current[protocol];
        if (state?.id === result.id) state.bytesSent = Math.max(state.bytesSent, result.bytesSent);
        return result;
    }

    async function close(protocol, body) {
        const result = await post(protocol + '/close', body);
        if (current[protocol]?.id === body.id && current[protocol].state !== 'closed') resync(await getRuntime());
        return result;
    }

    function reset() {
        for (const protocol of Object.keys(types)) {
            current[protocol] = null;
            cursors[protocol] = NO_EVENT_SEQUENCE;
            EventBus.emit(types[protocol].STATE_CHANGE, null);
        }
    }

    return {
        api: {
            tcpConnect: body => open('tcp', 'tcp/connect', body),
            tcpSend: body => send('tcp', body),
            tcpClose: body => close('tcp', body),
            udpOpen: body => open('udp', 'udp/open', body),
            udpSend: body => send('udp', body),
            udpClose: body => close('udp', body)
        },
        current,
        getRuntime,
        handleEvent,
        resync,
        reset
    };
}
