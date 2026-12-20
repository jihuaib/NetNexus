const WINDOW_READY_FALLBACK_MS = 500;
const BMP_SOURCE_KEY = /^source:[a-f0-9]{64}$/i;

export const processMonitorPath = '/monitor/process-resource-manager';
export const yangEditPath = '/monitor/netconf-edit-config';
export const yangNotificationsPath = '/monitor/netconf-notifications';

export function openYangMonitor(mode, name, context) {
    if (name === 'netconf-notifications') return openMonitor(mode, yangNotificationsPath, name);
    if (name !== 'netconf-edit-config') throw new Error('无效的 NETCONF 窗口');
    const { profileId, compileId, nodeId, target } = context;
    const route = yangEditPath + '?' + new URLSearchParams({ profileId, compileId, nodeId, target });
    return openMonitor(mode, route, name);
}

export const grpcMonitorPath = '/monitor/grpc-message-log';
export const snmpMonitorPath = '/monitor/snmp-trap';
export const monitorPath = '/monitor/syslog-message-log';
export const bmpMonitorPath = '/monitor/bmp-client';

function bmpRoute(clientKey) {
    if (!BMP_SOURCE_KEY.test(clientKey)) throw new Error('无效的 BMP 客户端');
    return bmpMonitorPath + '?' + new URLSearchParams({ clientKey });
}

export function openBmpMonitor(mode, clientKey) {
    const opened = window.open('/#' + bmpRoute(clientKey), '_blank');
    if (!opened && mode !== 'desktop') throw new Error('请允许此站点打开监控窗口');
}

// Remove the single-use desktop grant before the hash router sees it or stores it in history.
export function consumeBootstrap() {
    const params = new URLSearchParams(location.hash.slice(1));
    if (!params.has('bootstrap')) return null;
    const target = params.get('route') || '';
    let route = [monitorPath, processMonitorPath, snmpMonitorPath, grpcMonitorPath, yangNotificationsPath].includes(
        target
    )
        ? target
        : '/';
    if (target.startsWith(yangEditPath + '?')) route = target;
    if (target.startsWith(bmpMonitorPath + '?')) {
        route = bmpRoute(new URLSearchParams(target.slice(bmpMonitorPath.length + 1)).get('clientKey'));
    }
    history.replaceState(null, '', '/#' + route);
    return params.get('bootstrap');
}

export function openProcessMonitor(session) {
    if (session) return openMonitor(session.status.value.mode, processMonitorPath);
    return window.windowApi?.openMonitor?.('process-resource-manager');
}

export function openGrpcMonitor(mode) {
    return openMonitor(mode, grpcMonitorPath, 'grpc-message-log');
}

export function openSnmpMonitor(mode) {
    return openMonitor(mode, snmpMonitorPath, 'snmp-trap');
}

export function openSyslogMonitor(mode) {
    return openMonitor(mode, monitorPath);
}

function openMonitor(mode, path, name = '_blank') {
    // Browser tabs inherit the same-origin session. Tauri intercepts the request for a managed WebView.
    // Reuse one editor. A new context must reload its profile-scoped event stream.
    const page = mode !== 'desktop' && name === 'netconf-edit-config' ? '/?editor=' + Date.now() : '/';
    const opened = window.open(page + '#' + path, mode === 'desktop' ? '_blank' : name);
    if (opened && name !== '_blank') opened.focus();
    if (!opened && mode !== 'desktop') throw new Error('请允许此站点打开监控窗口');
    return { status: 'success', data: null };
}

export function signalStartupError() {
    window.dispatchEvent(new CustomEvent('netnexus:error', { detail: '无法登录或载入服务状态' }));
}

export function signalReadyAfterPaint() {
    // A hidden WebView may suspend animation frames until the splash has closed.
    let signalled = false;
    const ready = () => {
        if (signalled) return;
        signalled = true;
        clearTimeout(fallback);
        window.dispatchEvent(new Event('netnexus:ready'));
    };
    const fallback = setTimeout(ready, WINDOW_READY_FALLBACK_MS);
    requestAnimationFrame(() => requestAnimationFrame(ready));
}

export function onConfigChanged(handler) {
    window.addEventListener('netnexus:config-changed', handler);
    return () => window.removeEventListener('netnexus:config-changed', handler);
}

export function onOpenSettings(handler) {
    window.addEventListener('netnexus:open-settings', handler);
    return () => window.removeEventListener('netnexus:open-settings', handler);
}

export function onOpenAbout(handler) {
    window.addEventListener('netnexus:open-about', handler);
    return () => window.removeEventListener('netnexus:open-about', handler);
}

export function openSoftwareInfo() {
    return window.commonApi.openSoftwareInfo();
}

export function openDeveloperOptions(session) {
    if (session) return session.settings.openDeveloperOptions();
    return window.commonApi.openDeveloperOptions();
}

export async function getChangelogState(session) {
    if (session) return session.settings.getChangelogState();
    if (!window.commonApi?.getChangelogState || !window.commonApi?.markChangelogSeen) return null;
    const result = await window.commonApi.getChangelogState();
    if (result?.status !== 'success') throw new Error(result?.msg || '读取更新日志状态失败');
    return result.data;
}

export async function markChangelogSeen(session, version) {
    if (session) return session.settings.markChangelogSeen(version);
    const result = await window.commonApi.markChangelogSeen(version);
    if (result?.status !== 'success') throw new Error(result?.msg || '保存更新日志状态失败');
}
