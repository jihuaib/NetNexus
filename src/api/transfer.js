import { NO_EVENT_SEQUENCE } from '../transport/events';
import { isRevisionConflict } from '../transport/session';
import { shallowRef } from 'vue';
import EventBus from '../utils/eventBus';
import { TFTP_SUB_EVT_TYPES } from '../const/tftpConst';
import { FTP_SUB_EVT_TYPES } from '../const/ftpConst';

// Each editor owns the revision it actually loaded. A runtime snapshot cannot
// grant an older draft permission to overwrite another window's changes.
function revisionedDocument(request, path, conflict) {
    let revision;
    async function load() {
        const saved = await request(path);
        revision = saved.revision;
        return saved;
    }
    async function save(body, method = 'PUT') {
        if (revision === undefined) throw new Error('请先加载配置');
        try {
            const saved = await request(path, method, body, { 'If-Match': String(revision) });
            revision = saved.revision;
            return saved;
        } catch (error) {
            if (isRevisionConflict(error)) EventBus.emit(conflict);
            throw error;
        }
    }
    function advance(previous, next) {
        if (revision === previous) revision = next;
    }
    return { load, save, advance, revision: () => revision, reset: () => (revision = undefined) };
}

function createServer(request, protocol, statusType) {
    const config = revisionedDocument(request, '/' + protocol + '/config', protocol + ':config-conflict');
    const runtime = shallowRef(null);
    const path = '/' + protocol + '/runtime';
    let snapshotSeq = NO_EVENT_SEQUENCE;

    function apply(state) {
        if (state.seq < snapshotSeq) return;
        snapshotSeq = state.seq;
        const latest = runtime.value;
        // A transfer update can arrive while the runtime snapshot is in flight.
        runtime.value = latest?.seq > state.seq ? { ...state, stats: latest.stats, seq: latest.seq } : state;
    }

    async function setRunning(running, user) {
        const revision = running ? config.revision() : runtime.value?.revision;
        if (revision === undefined) throw new Error('请先加载配置');
        try {
            const state = await request(path, 'PUT', { running, revision, user });
            apply(state);
            return state;
        } catch (error) {
            if (isRevisionConflict(error)) {
                EventBus.emit(protocol + ':config-conflict');
                apply(await request(path));
            }
            throw error;
        }
    }

    return {
        runtime,
        getRuntime: () => request(path),
        getConfig: async () => (await config.load()).config,
        saveConfig: async payload => (await config.save(payload)).config,
        setRunning,
        resync(state) {
            apply(state);
            EventBus.emit(protocol + ':resync');
        },
        handleEvent(frame, refresh) {
            if (frame.data?.status !== 'success') return;
            const payload = frame.data.data;
            if (payload.type === statusType) refresh();
            else if (payload.stats && frame.seq > (runtime.value?.seq ?? NO_EVENT_SEQUENCE)) {
                runtime.value = { ...runtime.value, stats: payload.stats, seq: frame.seq };
            }
            EventBus.emit(frame.type, frame.data);
        },
        reset() {
            config.reset();
            snapshotSeq = NO_EVENT_SEQUENCE;
            runtime.value = null;
        }
    };
}

export function createTransfers(request) {
    const ftp = createServer(request, 'ftp', FTP_SUB_EVT_TYPES.SERVER_STATUS);
    const tftp = createServer(request, 'tftp', TFTP_SUB_EVT_TYPES.SERVER_STATUS);
    const users = revisionedDocument(request, '/ftp/users', 'ftp:users-conflict');
    const settings = revisionedDocument(request, '/ftp/settings', 'ftp:settings-conflict');

    // The user list and its retention limit share one encrypted file. Changes in
    // this window advance the other editor only if both started at the same revision.
    async function changeAccounts(editor, other, body, method) {
        const base = editor.revision();
        const result = await editor.save(body, method);
        other.advance(base, result.revision);
        return result;
    }

    return {
        ftp,
        tftp,
        ftpApi: {
            getFtpConfig: ftp.getConfig,
            saveFtpConfig: config => ftp.saveConfig({ port: Number(config.port) }),
            startFtp: (_config, user) => ftp.setRunning(true, user),
            stopFtp: () => ftp.setRunning(false),
            getClientList: () => request('/ftp/clients'),
            getFtpUserList: async () => (await users.load()).users,
            addFtpUser: async user => (await changeAccounts(users, settings, user)).users,
            deleteFtpUser: async ({ username }) => (await changeAccounts(users, settings, { username }, 'DELETE')).users
        },
        tftpApi: {
            getTftpConfig: tftp.getConfig,
            saveTftpConfig: tftp.saveConfig,
            startTftp: () => tftp.setRunning(true),
            stopTftp: () => tftp.setRunning(false),
            getTransferList: () => request('/tftp/transfers'),
            clearTransferHistory: () => request('/tftp/transfers', 'DELETE')
        },
        commonApi: {
            selectDirectory: () => request('/transfers/directory', 'POST', {}),
            getFtpSettings: async () => (await settings.load()).config,
            saveFtpSettings: async payload => (await changeAccounts(settings, users, payload)).config
        },
        reset() {
            ftp.reset();
            tftp.reset();
            users.reset();
            settings.reset();
        }
    };
}
