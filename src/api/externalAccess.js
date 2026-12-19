// Keep the revision with the form which loaded it. Another open settings
// dialog must not authorize overwriting an older draft.
export function createExternalAccessApi(request) {
    const path = '/external-access/config';
    let revision;
    return {
        async getApiSettings() {
            const saved = await request(path);
            revision = saved.revision;
            return saved.config;
        },
        async saveApiSettings(input) {
            if (revision === undefined) throw new Error('请重新加载接入设置');
            const saved = await request(path, 'PUT', input, { 'If-Match': String(revision) });
            revision = saved.revision;
            return saved.status;
        },
        getApiServerStatus: () => request('/external-access/runtime')
    };
}
