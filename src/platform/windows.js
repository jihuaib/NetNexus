export const monitorPath = '/monitor/syslog-message-log';

// Remove the single-use desktop grant before the hash router sees it or stores it in history.
export function consumeBootstrap() {
    const params = new URLSearchParams(location.hash.slice(1));
    if (!params.has('bootstrap')) return null;
    const route = params.get('route') === monitorPath ? monitorPath : '/';
    history.replaceState(null, '', '/#' + route);
    return params.get('bootstrap');
}

export function openSyslogMonitor(mode) {
    // Browser tabs inherit the same-origin session. Tauri intercepts the request for a managed WebView.
    const opened = window.open('/#' + monitorPath, '_blank');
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
