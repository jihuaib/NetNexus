// Revisions belong to the document loaded by this session, including after a reset.
export function createTools(request) {
    const revisions = new Map();
    const post = (path, input) => request('/tools/' + path, 'POST', input);

    // A settings dialog and the settings route can share the same desktop session.
    let wiresharkPending;
    async function requestWireshark(method, suffix = '') {
        if (wiresharkPending) {
            if (method === 'GET') return wiresharkPending;
            throw new Error('请等待当前 Wireshark 操作完成');
        }
        try {
            wiresharkPending = request('/desktop/wireshark' + suffix, method).catch(error => {
                if (error.name === 'AbortError') throw new Error('Wireshark 操作超时，请刷新状态后重试');
                throw error;
            });
            return await wiresharkPending;
        } finally {
            wiresharkPending = null;
        }
    }

    function document(name) {
        const path = '/tools/' + name;
        async function update(method, input) {
            const headers = {};
            if (method !== 'GET') {
                if (!revisions.has(path)) throw new Error('请重新加载配置后再保存');
                headers['If-Match'] = String(revisions.get(path));
            }
            const { config, revision } = await request(path, method, input, headers);
            revisions.set(path, revision);
            return config;
        }
        return { load: () => update('GET'), save: input => update('PUT', input), reset: () => update('DELETE') };
    }

    const connections = document('http/connections');
    const settings = document('settings');
    const calculator = document('tcp-ao/state');
    return {
        reset: () => revisions.clear(),
        api: {
            generateString: input => post('strings', input),
            getGenerateStringHistory: () => request('/tools/strings/history'),
            clearGenerateStringHistory: () => request('/tools/strings/history', 'DELETE'),
            parsePacket: input => post('packets', input),
            parsePacketNoSaveHistory: input => post('packets?history=false', input),
            getPacketParserHistory: () => request('/tools/packets/history'),
            clearPacketParserHistory: () => request('/tools/packets/history', 'DELETE'),
            calculateTcpAoMac: input => post('tcp-ao/mac', input),
            getTcpAoMacState: calculator.load,
            saveTcpAoMacState: state => calculator.save({ ...state, formState: { ...state.formState, key: '' } }),
            getHttpApiConnections: connections.load,
            saveHttpApiConnections: connections.save,
            resetHttpApiConnections: connections.reset,
            sendHttpApiRequest: input => post('http/request', input)
        },
        network: {
            getListeningPorts: () => request('/tools/ports'),
            killProcess: pid => post('ports/terminate', { pid }),
            getNetworkInfo: () => request('/tools/interfaces'),
            manageNetwork: input => post('interfaces', input),
            getRoutes: () => request('/tools/routes'),
            manageRoute: input => post('routes', input),
            getVlanInterfaces: () => request('/tools/vlans'),
            createVlanInterface: input => post('vlans', input),
            deleteVlanInterface: input => request('/tools/vlans', 'DELETE', input)
        },
        settings: { getToolsSettings: settings.load, saveToolsSettings: settings.save },
        wireshark: {
            getWiresharkBmpPluginStatus: () => requestWireshark('GET'),
            installWiresharkBmpPlugin: () => requestWireshark('PUT'),
            uninstallWiresharkBmpPlugin: () => requestWireshark('DELETE'),
            openWiresharkPluginDirectory: () => requestWireshark('POST', '/directory')
        }
    };
}
