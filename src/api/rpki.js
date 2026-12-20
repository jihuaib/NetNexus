import { shallowReactive, shallowRef } from 'vue';

export function createRpkiApi(request) {
    const runtime = shallowRef(null);
    // Keep invalidations, never a second copy of the potentially large tables.
    const changes = shallowReactive({ clients: 0, roas: 0, aspas: 0, 'router-keys': 0 });
    const getRuntime = () => request('/rpki/runtime');

    function apply(state) {
        const previous = runtime.value;
        if (state.seq < previous?.seq || state.revision < previous?.revision) return;
        runtime.value = state;
    }

    function upload(collection, file, limit) {
        const query = limit === null || limit === undefined ? '' : '?' + new URLSearchParams({ limit });
        return request('/rpki/' + collection + '/import' + query, 'POST', file, {
            'X-File-Name': encodeURIComponent(file.name)
        });
    }

    return {
        runtime,
        changes,
        getRuntime,
        getConfig: () => request('/rpki/config'),
        saveConfig: (config, revision) => request('/rpki/config', 'PUT', config, { 'If-Match': String(revision) }),
        async setRunning(running, revision) {
            const state = await request('/rpki/runtime', 'PUT', { running, revision });
            apply(state);
            return state;
        },
        api: {
            getClientList: () => request('/rpki/clients'),
            getRouterKeyList: () => request('/rpki/router-keys'),
            addRouterKey: record => request('/rpki/router-keys', 'POST', record),
            deleteRouterKey: record => request('/rpki/router-keys', 'DELETE', record),
            getRoaList: options => request('/rpki/roas/query', 'POST', options),
            addRoa: record => request('/rpki/roas', 'POST', record),
            deleteRoa: record => request('/rpki/roas', 'DELETE', record),
            deleteAllRoa: () => request('/rpki/roas/all', 'DELETE'),
            getAspaList: options => request('/rpki/aspas/query', 'POST', options),
            addAspa: record => request('/rpki/aspas', 'POST', record),
            deleteAspa: record => request('/rpki/aspas', 'DELETE', record),
            deleteAllAspa: () => request('/rpki/aspas/all', 'DELETE')
        },
        upload,
        resync(state) {
            apply(state);
            for (const key of Object.keys(changes)) changes[key]++;
        },
        handleEvent(frame, resync) {
            if (frame.data?.status !== 'success') return;
            const event = frame.data.data;
            if (event?.type === 'runtime') {
                // Clear stale data as soon as a stop is observed, even if another
                // window immediately starts a new cache before the GET returns.
                const current = runtime.value;
                if (current?.running && frame.seq > current.seq && event.data?.running === false) {
                    apply({ revision: current.revision, ...event.data, seq: frame.seq });
                }
                getRuntime().then(apply).catch(resync);
            } else if (event && Object.hasOwn(changes, event.type)) changes[event.type]++;
        },
        reset() {
            runtime.value = null;
            for (const key of Object.keys(changes)) changes[key] = 0;
        }
    };
}
