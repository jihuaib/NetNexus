import { ref } from 'vue';
import { API_BASE } from './session';

export const NO_EVENT_SEQUENCE = -1;
const INITIAL_RECONNECT_MS = 500;
const MAX_RECONNECT_MS = 10000;
const BACKOFF_FACTOR = 2;

export function createEventStream(session, { checkSession, loadSnapshot, onSnapshot, onEvent }) {
    const online = ref(false);
    let socket;
    let retryTimer;
    let backoff = INITIAL_RECONNECT_MS;

    function disconnect() {
        clearTimeout(retryTimer);
        socket?.close();
        socket = null;
        online.value = false;
    }

    function connect(scope) {
        disconnect();
        const url = new URL(API_BASE + '/events', location.origin);
        url.protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
        url.searchParams.set('scope', scope);
        const connection = new WebSocket(url, ['netnexus.v2', 'auth.' + session.token]);
        socket = connection;

        // Subscribe before fetching the snapshot so reconnects also recover missed events.
        async function resync() {
            try {
                const snapshot = await loadSnapshot();
                if (socket !== connection || connection.readyState !== WebSocket.OPEN) return;
                onSnapshot(snapshot);
                online.value = true;
                backoff = INITIAL_RECONNECT_MS;
            } catch {
                connection.close();
            }
        }

        connection.onopen = resync;
        connection.onmessage = e => {
            if (connection !== socket) return;
            try {
                const frame = JSON.parse(e.data);
                if (frame.type === 'resync') resync();
                else onEvent(frame, resync);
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
                    await checkSession();
                } catch {
                    if (!session.token) return;
                }
                if (connection === socket) connect(scope);
            }, backoff);
            backoff = Math.min(MAX_RECONNECT_MS, backoff * BACKOFF_FACTOR);
        };
    }

    return { online, connect, disconnect };
}
