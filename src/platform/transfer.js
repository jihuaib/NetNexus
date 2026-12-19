import { computed, inject, onActivated, onDeactivated, ref, watch } from 'vue';
import { notify } from '../utils/notify';
import EventBus from '../utils/eventBus';
import { viewApi } from './viewApi';

export function useTransferPlatform() {
    const session = inject('rustSession', null);
    if (!session) {
        return { session, ftpApi: window.ftpApi, tftpApi: window.tftpApi, commonApi: window.commonApi };
    }
    const { ftpApi, tftpApi, commonApi } = session.transfers;
    return { session, ftpApi: viewApi(ftpApi), tftpApi: viewApi(tftpApi), commonApi: viewApi(commonApi) };
}

export function useTransferRuntime(session, protocol, reload, applyState) {
    const serverLoading = ref(false);
    const stopping = ref(false);
    const disconnected = computed(() => Boolean(session && !session.online.value));
    const unavailable = computed(() => disconnected.value || serverLoading.value || stopping.value);
    if (session) {
        // Nested keep-alive outlets can mount another copy in an inactive workspace.
        // Only the visible editor should consume a conflict or load a new revision.
        const conflict = protocol + ':config-conflict';
        const id = Symbol(protocol);
        let previous;
        let unsubscribe;
        onActivated(() => {
            EventBus.on(conflict, id, reload);
            unsubscribe = watch(
                session.transfers[protocol].runtime,
                state => {
                    if (!state || state.running === undefined) return;
                    applyState(state, previous);
                    if (previous && state.revision !== previous.revision && !serverLoading.value) reload();
                    previous = state;
                },
                { immediate: true }
            );
        });
        onDeactivated(() => {
            EventBus.off(conflict, id);
            unsubscribe?.();
        });
    }
    return { disconnected, unavailable, serverLoading, stopping };
}

// Subscribe first, then replay events that arrived during the snapshot request.
// The UI may be kept alive while another tab is active.
export function useTransferList(protocol, id, load, update, errorMessage) {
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
                for (const event of pending) update(event);
                pending = [];
                loading.value = false;
                if (overflow) refresh();
            }
        }
    }
    function receive(event) {
        if (loading.value) {
            if (pending.length >= 256) overflow = true;
            else pending.push(event);
        } else update(event);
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
