import { inject } from 'vue';

// Electron provides two separate preload contracts. Migrated windows use the injected session only.
export function useSyslogPlatform() {
    const session = inject('rustSession', null);
    if (session) return { session, syslogApi: session.api, windowApi: session.api };
    return { session, syslogApi: window.syslogApi, windowApi: window.windowApi };
}
