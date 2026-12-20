import { computed, inject, onActivated, onDeactivated, ref, watch } from 'vue';
import { isRevisionConflict } from '../transport/session';
import { viewApi } from './viewApi';

export function useRpki() {
    const session = inject('rustSession', null);
    const api = session ? viewApi(session.rpki.api) : window.rpkiApi;
    const datasetUnavailable = computed(() =>
        Boolean(session && (!session.online.value || !session.rpki.runtime.value?.running))
    );
    return { api, session, datasetUnavailable };
}

export function useRpkiConfig() {
    const { api, session } = useRpki();
    const disconnected = computed(() => Boolean(session && !session.online.value));
    const configReady = ref(!session);
    if (!session) return { api, session, disconnected, configReady, observe: () => {} };

    const { rpki, bmp } = session;
    // A snapshot or a stop in another window must never advance the revision
    // of the configuration being edited here.
    let revision;
    let reload;
    let saving = false;
    let loading = false;

    async function loadRpkiConfig() {
        loading = true;
        configReady.value = false;
        try {
            const saved = await rpki.getConfig();
            revision = saved.revision;
            configReady.value = true;
            return saved.config;
        } finally {
            loading = false;
        }
    }

    async function change(operation) {
        try {
            if (revision === undefined) throw new Error('请先加载 RPKI 配置');
            return await operation();
        } catch (error) {
            if (isRevisionConflict(error)) {
                await reload();
                rpki.resync(await rpki.getRuntime());
            }
            throw error;
        }
    }

    async function saveRpkiConfig(config) {
        saving = true;
        try {
            const saved = await change(() => rpki.saveConfig(config, revision));
            revision = saved.revision;
            return saved.config;
        } finally {
            saving = false;
        }
    }

    function observe(refreshConfig, applyState, refreshClients) {
        reload = refreshConfig;
        let active = false;
        let pending = false;
        let refreshing = false;
        async function refresh() {
            if (refreshing) {
                pending = true;
                return;
            }
            refreshing = true;
            try {
                do {
                    pending = false;
                    if (active && rpki.runtime.value?.running) await refreshClients();
                } while (pending);
            } finally {
                refreshing = false;
            }
        }
        watch(
            rpki.runtime,
            state => {
                if (!state) return;
                applyState(state);
                if (!saving && !loading && active && (!configReady.value || state.revision > revision)) void reload();
            },
            { immediate: true }
        );
        watch([() => rpki.runtime.value?.running, () => rpki.changes.clients], refresh);
        onActivated(() => {
            active = true;
            if (!saving && !loading && rpki.runtime.value?.revision > revision) void reload();
            void refresh();
        });
        onDeactivated(() => {
            active = false;
        });
    }

    return {
        session,
        disconnected,
        configReady,
        observe,
        api: {
            ...api,
            ...viewApi(
                {
                    loadRpkiConfig,
                    saveRpkiConfig,
                    startRpki: () => change(() => rpki.setRunning(true, revision)),
                    stopRpki: () => change(() => rpki.setRunning(false, rpki.runtime.value?.revision)),
                    loadTcpAoSettings: () => bmp.api.loadTcpAoSettings({ readOnly: true }),
                    loadTcpMd5Settings: () => bmp.api.loadTcpMd5Settings({ readOnly: true })
                },
                { startRpki: 'RPKI 服务器已启动', stopRpki: 'RPKI 服务器已停止' }
            )
        }
    };
}

// Hold only the File chosen in this modal. The browser streams it as the body
// and the server never accepts a local or remote filesystem path.
export function useRpkiImport(collection) {
    const session = inject('rustSession', null);
    const selectedFilePath = ref('');
    let selected;
    function onFilesDropped([file]) {
        if (!session || !file) return;
        selected = file;
        selectedFilePath.value = file.name;
    }
    if (!session) {
        const api = window.rpkiApi;
        return {
            selectedFilePath,
            onFilesDropped,
            selectJsonFile: collection === 'roas' ? api.selectRoaJsonFile : api.selectAspaJsonFile,
            importJson: collection === 'roas' ? api.importRoaJson : api.importAspaJson
        };
    }
    const api = viewApi({
        selectJsonFile() {
            return new Promise(resolve => {
                const input = document.createElement('input');
                input.type = 'file';
                input.accept = '.json,application/json';
                input.oncancel = () => resolve(null);
                input.onchange = () => {
                    selected = input.files[0];
                    resolve(selected?.name);
                };
                input.click();
            });
        },
        importJson({ filePath, limit }) {
            if (!selected || selected.name !== filePath) throw new Error('请重新选择 JSON 文件');
            if (!session.rpki.runtime.value?.running) throw new Error('请先启动 RPKI 服务');
            return session.rpki.upload(collection, selected, limit);
        }
    });
    return { ...api, selectedFilePath, onFilesDropped };
}
