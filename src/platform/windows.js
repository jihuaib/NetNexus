export const processMonitorPath = '/monitor/process-resource-manager';
export const monitorPath = '/monitor/syslog-message-log';
export const bmpMonitorPath = '/monitor/bmp-client';

function bmpRoute(clientKey) {
    if (!/^source:[a-f0-9]{64}$/i.test(clientKey)) throw new Error('无效的 BMP 客户端');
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
    let route = [monitorPath, processMonitorPath].includes(target) ? target : '/';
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

export function openSyslogMonitor(mode) {
    return openMonitor(mode, monitorPath);
}

function openMonitor(mode, path) {
    // Browser tabs inherit the same-origin session. Tauri intercepts the request for a managed WebView.
    const opened = window.open('/#' + path, '_blank');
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
    const fallback = setTimeout(ready, 500);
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
