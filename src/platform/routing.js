import EventBus from '../utils/eventBus';
import { mrtFiles } from './mrt';
import { openBmpMonitor } from './windows';

// Preserve the contracts of the existing shared views at one boundary. All I/O stays
// in the Rust HTTP client. Nothing here is installed in the Electron entry point.
const messages = {
    stopBgp: 'BGP 已停止',
    stopBmp: 'BMP 已停止',
    configIpv4Peer: '邻居已配置',
    configIpv6Peer: '邻居已配置',
    deletePeer: '邻居已删除',
    importRouteViewsData: 'MRT 导入完成',
    sendRawPacket: '报文已发送'
};
function viewApi(api) {
    const bindings = {};
    for (const [name, operation] of Object.entries(api)) {
        bindings[name] = async (...args) => {
            try {
                const data = await operation(...args);
                return { status: 'success', msg: messages[name] || '', data };
            } catch (error) {
                return { status: 'error', msg: error.message, data: null };
            }
        };
    }
    return Object.freeze(bindings);
}

export function installRoutingViews(bgp, bmp, status) {
    const subscriptions = new Set();
    const apis = {
        bgpApi: viewApi({ ...bgp.api, ...mrtFiles(bgp.api) }),
        bmpApi: viewApi(bmp.api),
        // Both existing TCP profile editors use the legacy shared settings namespace.
        rpkiApi: viewApi({
            loadTcpAoSettings: bmp.api.loadTcpAoSettings,
            saveTcpAoSettings: bmp.api.saveTcpAoSettings,
            loadTcpMd5Settings: bmp.api.loadTcpMd5Settings,
            saveTcpMd5Settings: bmp.api.saveTcpMd5Settings
        }),
        windowApi: viewApi({
            openMonitor(name, { clientKey }) {
                if (name !== 'bmp-client') throw new Error('不支持此监控窗口');
                openBmpMonitor(status.value.mode, clientKey);
            },
            subscribeEventScope(scope) {
                subscriptions.add(scope);
            },
            unsubscribeEventScope(scope) {
                subscriptions.delete(scope);
            }
        })
    };
    for (const [name, value] of Object.entries(apis)) {
        Object.defineProperty(window, name, { value, configurable: true });
    }
    function handleEvent({ type, data }) {
        if (type === 'bmp:routeLensInvalidated' && !subscriptions.has('bmp-route-lens')) return;
        if (type === 'bmp:routeAssuranceInvalidated' && !subscriptions.has('bmp-route-assurance')) return;
        if (!type.startsWith('bgp:') && !type.startsWith('bmp:')) return;
        EventBus.emit(type, type.endsWith(':runtimeChanged') ? data : { status: 'success', msg: '', data });
    }
    function reset() {
        subscriptions.clear();
        bgp.reset();
        bmp.reset();
    }
    function dispose() {
        reset();
        for (const name of Object.keys(apis)) delete window[name];
    }
    return { handleEvent, reset, dispose };
}
