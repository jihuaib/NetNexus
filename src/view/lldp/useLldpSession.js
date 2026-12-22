import { computed, onActivated, onDeactivated, onMounted, onUnmounted, ref, shallowRef } from 'vue';

export async function invokeLldp(method, ...args) {
    if (!window.lldpApi) throw new Error('请在 NetNexus 桌面应用中使用 LLDP。');
    const result = await window.lldpApi[method](...args);
    if (result.status !== 'success') throw new Error(result.msg || 'LLDP 操作失败');
    return result.data;
}

// The monitor's read-only endpoint is scoped by the main process to one LLDP neighbor.
export function useLldpSession({ onReload, monitor = false } = {}) {
    const read = monitor ? 'getNeighborPrefixes' : 'getState';
    const state = shallowRef({ running: false, neighbors: [], txCount: 0, rxCount: 0 });
    const error = ref('');
    const pollError = ref('');
    const failure = computed(() => error.value || pollError.value || state.value.error);
    const busy = ref(false);
    let active = false;
    let timer;
    // A pending state request must not overwrite a newer clear or stop result.
    let revision = 0;

    function schedulePoll() {
        clearTimeout(timer);
        if (!active || (!monitor && !state.value.running)) return;
        const current = revision;
        timer = setTimeout(
            async () => {
                try {
                    const next = await invokeLldp(read);
                    if (current !== revision) return;
                    pollError.value = '';
                    state.value = next;
                } catch (err) {
                    if (current === revision) pollError.value = err.message;
                } finally {
                    if (current === revision) schedulePoll();
                }
            },
            state.value.running ? 1000 : 3000
        );
    }

    async function run(method, ...args) {
        if (busy.value) return;
        busy.value = true;
        error.value = '';
        pollError.value = '';
        revision++;
        clearTimeout(timer);
        try {
            state.value = await invokeLldp(method, ...args);
            if (method === read) await onReload?.();
        } catch (err) {
            if (monitor) pollError.value = err.message;
            else error.value = err.message;
        } finally {
            busy.value = false;
            schedulePoll();
        }
    }

    function reload() {
        run(read);
    }

    function deactivate() {
        active = false;
        revision++;
        clearTimeout(timer);
    }

    function activate() {
        active = true;
        reload();
    }

    if (monitor) onMounted(activate);
    else {
        onActivated(activate);
        onDeactivated(deactivate);
    }
    onUnmounted(deactivate);

    return { state, failure, busy, run, reload };
}
