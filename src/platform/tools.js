import { inject } from 'vue';
import { viewApi } from './viewApi';

export function useToolsPlatform() {
    const session = inject('rustSession', null);
    if (!session) {
        return {
            session,
            wiresharkAvailable: true,
            toolsApi: window.toolsApi,
            nativeApi: window.nativeApi,
            commonApi: window.commonApi
        };
    }
    const { tools, sockets } = session;
    const wiresharkAvailable = session.status.value?.mode === 'desktop';
    return {
        session,
        wiresharkAvailable,
        toolsApi: viewApi({ ...tools.api, ...sockets.api }),
        nativeApi: viewApi(tools.network),
        commonApi: viewApi(wiresharkAvailable ? { ...tools.settings, ...tools.wireshark } : tools.settings)
    };
}
