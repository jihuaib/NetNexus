import { inject } from 'vue';
import { createExternalAccessApi } from '../api/externalAccess';
import { viewApi } from './viewApi';

export function useExternalAccessPlatform() {
    const session = inject('rustSession', null);
    return session ? viewApi(createExternalAccessApi(session.request)) : window.commonApi;
}
