// Keep one revision per edited document. Starting a listener uses exactly the saved revision.
export function createRoutingApi(request, protocol) {
    const root = '/' + protocol.toLowerCase();
    const revisions = new Map();
    const api = {};
    function document(name) {
        const path = name === protocol + 'Config' ? root + '/config' : root + '/config/' + name;
        api['load' + name] = async options => {
            const { config, revision } = await request(path);
            // Reading profile choices or usage never updates an open editor's revision.
            if (!options?.readOnly) revisions.set(name, revision);
            return config;
        };
        api['save' + name] = async config => {
            if (!revisions.has(name)) throw new Error('请重新加载配置后再保存');
            const result = await request(path, 'PUT', config, { 'If-Match': String(revisions.get(name)) });
            revisions.set(name, result.revision);
            // Return only redacted credentials to the settings view.
            if (name === 'TcpAoSettings' || name === 'TcpMd5Settings') {
                const saved = await api['load' + name]();
                return result.runtimeReload ? { ...saved, runtimeReload: result.runtimeReload } : saved;
            }
            return config;
        };
    }
    document(protocol + 'Config');
    async function setRunning(running) {
        // Another window may have started the listener. Stop that revision without
        // granting an older local draft permission to overwrite the saved config.
        const revision = running ? revisions.get(protocol + 'Config') : (await request(root + '/config')).revision;
        if (revision === undefined) throw new Error('请先加载配置');
        return request(root + '/runtime', 'PUT', { running, revision });
    }
    api['start' + protocol] = () => setRunning(true);
    api['stop' + protocol] = () => setRunning(false);
    api.getRuntime = () => request(root + '/runtime');
    const post = (path, body) => request(root + path, 'POST', body);
    return { api, document, post, reset: () => revisions.clear() };
}
