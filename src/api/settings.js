import { shallowRef } from 'vue';

export function createSettingsApi(request) {
    const updateProgress = shallowRef(null);
    function applyUpdateProgress(progress) {
        // A status request may complete after a newer WebSocket snapshot.
        if (progress && (!updateProgress.value || progress.sequence > updateProgress.value.sequence)) {
            updateProgress.value = progress;
        }
    }
    async function updates(suffix = '', method, body, headers) {
        const state = await request('/desktop/updates' + suffix, method, body, headers);
        applyUpdateProgress(state.progress);
        return state;
    }
    return {
        updateProgress,
        applyUpdateProgress,
        reset: () => {
            updateProgress.value = null;
        },
        getStatus: () => request('/status'),
        getAbout: () => request('/about'),
        openDeveloperOptions: () => request('/desktop/developer-options', 'POST'),
        getChangelogState: () => request('/desktop/changelog'),
        markChangelogSeen: version => request('/desktop/changelog', 'PUT', { version }),
        getPreferences: () => request('/preferences'),
        saveTheme: theme => request('/preferences', 'PUT', { theme }),
        getLogging: () => request('/logging'),
        saveLogging: ({ logLevel, logMaxSizeMb, logMaxFiles }) =>
            request('/logging', 'PUT', { logLevel, logMaxSizeMb, logMaxFiles }),
        getUpdates: () => updates(),
        saveUpdateSettings: ({ autoCheckOnStartup, autoDownload }, revision) =>
            updates('', 'PUT', { autoCheckOnStartup, autoDownload }, { 'If-Match': String(revision) }),
        checkForUpdates: () => updates('/check', 'POST'),
        downloadUpdate: () => updates('/download', 'POST'),
        requestInstall: () => updates('/request-install', 'POST')
    };
}
