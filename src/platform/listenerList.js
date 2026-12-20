import { onActivated, onDeactivated, ref } from 'vue';
import { notify } from '../utils/notify';
import EventBus from '../utils/eventBus';

const MAX_PENDING_EVENTS = 256;

// Subscribe first, then replay events that arrived during the snapshot request.
// The UI may be kept alive while another tab is active.
export function useListenerList(protocol, id, load, update, errorMessage) {
    const rows = ref([]);
    let generation = 0;
    let pending = [];
    let overflow = false;
    const loading = ref(false);
    async function refresh() {
        const current = ++generation;
        pending = [];
        overflow = false;
        loading.value = true;
        try {
            const result = await load();
            if (current !== generation) return;
            if (result.status === 'success') rows.value = result.data || [];
            else notify.error(result.msg || errorMessage);
        } catch (error) {
            if (current === generation) notify.error(errorMessage + '，' + error.message);
        } finally {
            if (current === generation) {
                for (const event of pending) {
                    if (update(event) === false) overflow = true;
                }
                pending = [];
                loading.value = false;
                if (overflow) refresh();
            }
        }
    }
    function receive(event) {
        if (loading.value) {
            if (pending.length >= MAX_PENDING_EVENTS) overflow = true;
            else pending.push(event);
        } else if (update(event) === false) refresh();
    }
    onActivated(() => {
        EventBus.on(protocol + ':event', id, receive);
        EventBus.on(protocol + ':resync', id, refresh);
        refresh();
    });
    onDeactivated(() => {
        EventBus.off(protocol + ':event', id);
        EventBus.off(protocol + ':resync', id);
        generation++;
        pending = [];
        loading.value = false;
    });
    return { rows, loading, refresh };
}
