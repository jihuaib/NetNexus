// A renderer can request the native installation prompt, never approve it.
export function updateActions(session) {
    if (!session) return window.updaterApi;
    return {
        downloadUpdate: session.settings.downloadUpdate,
        quitAndInstall: session.settings.requestInstall
    };
}

export function updateView(progress) {
    const { phase, version, releaseNotes, percent, statusText } = progress;
    return {
        phase,
        info: version ? { version, releaseNotes } : null,
        checking: phase === 'checking',
        downloading: phase === 'downloading',
        available: Boolean(version) && (phase === 'available' || phase === 'failed'),
        downloaded: phase === 'ready',
        confirming: phase === 'confirming' || phase === 'installing',
        percent,
        statusText
    };
}
