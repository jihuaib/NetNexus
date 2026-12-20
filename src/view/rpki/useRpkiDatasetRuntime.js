import { inject, onActivated, onBeforeUnmount, onDeactivated, onMounted, watch } from 'vue';
import { RPKI_RUNTIME_CHANGED_EVENT } from '../../const/rpkiConst';
import EventBus from '../../utils/eventBus';

export function createRpkiDatasetRuntimeController({ clearDataset, refreshDataset }) {
    let active = false;
    let loadedForCurrentRuntime = false;
    let refreshPromise = null;

    const loadIfNeeded = () => {
        if (loadedForCurrentRuntime || refreshPromise) return refreshPromise;

        loadedForCurrentRuntime = true;
        let pendingRefresh;
        pendingRefresh = Promise.resolve()
            .then(refreshDataset)
            .catch(error => console.error('RPKI dataset refresh failed:', error))
            .finally(() => {
                if (refreshPromise === pendingRefresh) {
                    refreshPromise = null;
                    if (active && !loadedForCurrentRuntime) void loadIfNeeded();
                }
            });
        refreshPromise = pendingRefresh;
        return pendingRefresh;
    };

    return {
        activate() {
            active = true;
            return loadIfNeeded();
        },
        deactivate() {
            active = false;
        },
        runtimeChanged(state) {
            if (!state?.running) {
                loadedForCurrentRuntime = true;
                refreshPromise = null;
                clearDataset();
                return null;
            }

            loadedForCurrentRuntime = false;
            return active ? loadIfNeeded() : null;
        }
    };
}

export function useRpkiDatasetRuntime(pageId, options) {
    const controller = createRpkiDatasetRuntimeController(options);
    const handleRuntimeChanged = state => {
        const pending = controller.runtimeChanged(state);
        if (pending) void pending;
    };

    const session = inject('rustSession', null);
    if (session) {
        const { runtime, changes } = session.rpki;
        // Revalidate only the affected page. Keep inactive tabs lazy across
        // mutations and reconnects, but clear all cached rows immediately on stop.
        watch(
            [() => runtime.value?.running, () => changes[options.collection]],
            () => handleRuntimeChanged(runtime.value),
            { immediate: true }
        );
    } else {
        onMounted(() => EventBus.on(RPKI_RUNTIME_CHANGED_EVENT, pageId, handleRuntimeChanged));
        onBeforeUnmount(() => EventBus.off(RPKI_RUNTIME_CHANGED_EVENT, pageId));
    }
    onActivated(() => {
        void controller.activate();
    });
    onDeactivated(() => {
        controller.deactivate();
    });
}
