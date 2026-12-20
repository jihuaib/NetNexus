import { computed, inject, onActivated, onDeactivated, ref, watch } from 'vue';
import { isRevisionConflict } from '../transport/session';
import { viewApi } from './viewApi';
import { DEFAULT_RADIUS_USERS } from '../const/radiusConst';

const MAX_ACCOUNTS_BYTES = 512 * 1024;

function exampleAccounts(protocol) {
    const clients = [{ ipAddress: '127.0.0.1' }, { ipAddress: '::1' }];
    const users =
        protocol === 'radius'
            ? DEFAULT_RADIUS_USERS
            : [
                  {
                      username: 'demo',
                      password: 'demo',
                      enabled: true,
                      privilegeLevel: 15,
                      service: 'shell',
                      permitCommands: ['.*']
                  }
              ];
    return { clients, users };
}

async function readAccounts(file) {
    if (file.size > MAX_ACCOUNTS_BYTES) throw new Error('账号文件不能超过 512 KiB');
    let document;
    try {
        document = JSON.parse(await file.text());
    } catch {
        throw new Error('账号文件不是有效的 JSON');
    }
    if (!Array.isArray(document?.users) || (document.clients !== undefined && !Array.isArray(document.clients))) {
        throw new Error('账号文件需要 users 数组，可选的 clients 也应为数组');
    }
    const policy = { users: document.users, clients: document.clients || [] };
    for (const key of ['bindAddress', 'bindAddress6', 'enableIpv6']) {
        if (Object.hasOwn(document, key)) policy[key] = document[key];
    }
    return policy;
}

// Every mounted editor owns the revision of the draft it actually loaded.
// Looking up the history limit in another tab cannot advance that revision.
export function useService(protocol) {
    const session = inject('rustSession', null);
    const hasCredentials = ref(false);
    const accounts = ref(null);
    const disconnected = computed(() => Boolean(session && !session.online.value));
    if (!session) {
        return { api: window[protocol + 'Api'], session, hasCredentials, accounts, disconnected, observe: () => {} };
    }

    const listener = session.services.listeners[protocol];
    let revision;
    let reload;
    let unsubscribe;
    let pendingRefresh;

    function observe(refresh, apply) {
        reload = refresh;
        onActivated(() => {
            unsubscribe = watch(
                listener.runtime,
                state => {
                    if (!state) return;
                    apply(state);
                    if (revision !== undefined && state.revision > revision && !pendingRefresh) {
                        pendingRefresh = refresh().finally(() => {
                            pendingRefresh = null;
                        });
                    }
                },
                { immediate: true }
            );
        });
        onDeactivated(() => unsubscribe?.());
    }

    async function load() {
        const saved = await listener.getConfig();
        revision = saved.revision;
        hasCredentials.value = saved.hasCredentials;
        accounts.value = null;
        return saved.hasCredentials ? { ...saved.config, sharedSecret: '' } : saved.config;
    }

    async function change(operation) {
        try {
            return await operation();
        } catch (error) {
            if (isRevisionConflict(error)) {
                await reload?.();
                listener.resync(await listener.getRuntime());
            }
            throw error;
        }
    }

    async function save(input) {
        if (revision === undefined) throw new Error('请先加载配置');
        const originalRevision = revision;
        const config = { ...input };
        if (protocol === 'radius' || protocol === 'hwtacacs') {
            if (accounts.value) Object.assign(config, await readAccounts(accounts.value));
            else if (!hasCredentials.value) Object.assign(config, exampleAccounts(protocol));
            if (hasCredentials.value && !config.sharedSecret) delete config.sharedSecret;
        }
        const saved = await change(() => listener.saveConfig(config, originalRevision));
        revision = saved.revision;
        hasCredentials.value = saved.hasCredentials;
        accounts.value = null;
        return saved.config;
    }
    const start = () => change(() => listener.setRunning(true, revision));
    const stop = () => change(() => listener.setRunning(false, listener.runtime.value?.revision ?? revision));
    const suffix = protocol === 'hwtacacs' ? '' : protocol[0].toUpperCase() + protocol.slice(1);
    const api = viewApi({
        ['get' + suffix + 'Config']: load,
        ['save' + suffix + 'Config']: save,
        ['start' + suffix]: start,
        ['stop' + suffix]: stop,
        getLeaseList: listener.getLeaseList,
        releaseLease: id => listener.release(4, id),
        releaseDhcp6Lease: id => listener.release(6, id),
        getRequestList: listener.getRequestList,
        clearRequestHistory: listener.clearRequestHistory,
        getSessionList: listener.getSessionList
    });
    return { api, session, hasCredentials, accounts, disconnected, observe };
}
