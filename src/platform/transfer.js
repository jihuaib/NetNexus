import { computed, inject, onActivated, onDeactivated, ref, watch } from 'vue';
import EventBus from '../utils/eventBus';
import { viewApi } from './viewApi';

export { useListenerList as useTransferList } from './listenerList';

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
