import { inject } from 'vue';
import { viewApi } from './viewApi';

export function useToolsPlatform() {
    const session = inject('rustSession', null);
    if (!session) {
        return { session, toolsApi: window.toolsApi, nativeApi: window.nativeApi, commonApi: window.commonApi };
    }
    const { tools, sockets } = session;
    return {
        session,
        toolsApi: viewApi({ ...tools.api, ...sockets.api }),
        nativeApi: viewApi(tools.network),
        commonApi: viewApi(tools.settings)
    };
}
