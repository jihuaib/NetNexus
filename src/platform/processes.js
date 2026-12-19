import { inject } from 'vue';
import { viewApi } from './viewApi';

export function useProcessPlatform() {
    const session = inject('rustSession', null);
    return { session, processResourceApi: session ? viewApi(session.processes) : window.processResourceApi };
}
