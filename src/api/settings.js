export function createSettingsApi(request) {
    return {
        getStatus: () => request('/status'),
        getPreferences: () => request('/preferences'),
        saveTheme: theme => request('/preferences', 'PUT', { theme })
    };
}
