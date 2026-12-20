import { openYangMonitor, yangEditPath, yangNotificationsPath } from './windows';
import { createYangApi } from '../api/yang';
import EventBus from '../utils/eventBus';
import { YANG_EVENT } from '../const/yangConst';
import {
    hydrateNetconfNotificationHistory,
    installNetconfNotificationCollector,
    resetNetconfNotificationHistory
} from '../view/yang/useNetconfNotificationHistory';

const MAX_SOURCE_BYTES = 16 * 1024 * 1024;
const UPLOAD_BATCH_BYTES = 8 * 1024 * 1024;
const MAX_KEY_BYTES = 1024 * 1024;
let installed;

export function usesKeyUpload() {
    return Boolean(installed);
}

export function yangBridge(namespace) {
    return installed ? installed[namespace] : typeof window !== 'undefined' && window[namespace];
}

function selectFiles(directory = false, key = false) {
    return new Promise((resolve, reject) => {
        const input = document.createElement('input');
        input.type = 'file';
        input.multiple = !key;
        if (directory) {
            if (!('webkitdirectory' in input)) return reject(new Error('当前浏览器不支持目录选择，请改用导入文件'));
            input.webkitdirectory = true;
        } else if (!key) input.accept = '.yang';
        input.oncancel = () => resolve([]);
        input.onchange = () => {
            const files = Array.from(input.files).filter(file => key || /\.yang$/iu.test(file.name));
            if (input.files.length && !files.length) return reject(new Error('请选择 YANG 文件'));
            if (files.some(file => file.size > (key ? MAX_KEY_BYTES : MAX_SOURCE_BYTES)))
                return reject(new Error(key ? '私钥文件超过 1 MiB' : 'YANG 文件超过 16 MiB'));
            resolve(files);
        };
        input.click();
    });
}

function downloadXml(content, suggestedName) {
    const url = URL.createObjectURL(new Blob([content], { type: 'application/xml' }));
    const link = document.createElement('a');
    link.href = url;
    link.download = String(suggestedName || 'netconf-reply.xml').replace(/[\\/]/gu, '-');
    document.body.appendChild(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    return { canceled: false };
}

function bridge(methods) {
    return Object.fromEntries(
        Object.entries(methods).map(([key, call]) => [
            key,
            async payload => ({ status: 'success', data: await call(payload) })
        ])
    );
}

export function installYang(request, status, router) {
    const { netconfApi: nc, yangApi: models } = createYangApi(request);
    const revisions = new Map();
    const edits = () => router.currentRoute.value.path === yangEditPath;
    const notifications = () => router.currentRoute.value.path === yangNotificationsPath;
    const editorRequest = payload =>
        edits() ? { ...payload, editorCompileId: router.currentRoute.value.query.compileId } : payload;
    const dispose = installNetconfNotificationCollector(EventBus, YANG_EVENT);
    let selection = [];
    let privateKey;
    let keySelectionId = 0;
    const choose = async directory => {
        selection = await selectFiles(directory);
        const paths = selection.map(file => file.webkitRelativePath || file.name);
        return directory ? { directoryPath: paths[0]?.split('/')[0] || '' } : { filePaths: paths };
    };
    async function upload(method, { profileId }) {
        const files = selection;
        selection = [];
        let batch = [];
        let bytes = 0;
        const result = { imported: [], failed: [], summary: {} };
        async function send() {
            const next = await models[method]({
                profileId,
                files: batch,
                workspaceGeneration: result.workspaceGeneration
            });
            result.workspaceGeneration = next.workspaceGeneration;
            result.workspace = next.workspace;
            result.imported.push(...next.imported);
            result.failed.push(
                ...next.failed.map(item => ({ ...item, index: item.index + (result.summary.discovered || 0) }))
            );
            for (const [key, count] of Object.entries(next.summary)) {
                result.summary[key] = (result.summary[key] || 0) + count;
            }
            batch = [];
            bytes = 0;
        }
        for (const file of files) {
            if (batch.length && bytes + file.size > UPLOAD_BATCH_BYTES) await send();
            batch.push({ filePath: file.webkitRelativePath || file.name, source: await file.text() });
            bytes += file.size;
        }
        if (batch.length) await send();
        return result;
    }

    // Two profiles can both use a file named id_ed25519. Only use a file
    // for the draft that received the selection, including newly created drafts.
    async function withKey({ privateKeySelection, ...profile }) {
        if (
            profile.authMethod === 'privateKey' &&
            privateKey &&
            privateKeySelection === keySelectionId &&
            privateKey.name === profile.privateKeyPath
        )
            profile.privateKey = await privateKey.text();
        return profile;
    }

    installed = {
        windowApi: { openMonitor: (name, args) => openYangMonitor(status.value.mode, name, args) },
        yangApi: bridge({
            ...models,
            selectFiles: () => choose(false),
            selectDirectory: () => choose(true),
            importFiles: payload => upload('importFiles', payload),
            importDirectory: payload => upload('importDirectory', payload)
        }),
        netconfApi: bridge({
            ...nc,
            executeOperation: payload => nc.executeOperation(editorRequest(payload)),
            sendRpc: payload => nc.sendRpc(editorRequest(payload)),
            async listProfiles() {
                const result = await nc.listProfiles();
                for (const p of result.profiles) revisions.set(p.id, p.revision);
                return result;
            },
            async selectPrivateKey() {
                const [file] = await selectFiles(false, true);
                if (!file) return { filePath: '' };
                privateKey = file;
                return { filePath: file.name, selectionId: ++keySelectionId };
            },
            async saveProfile(profile) {
                const saved = await nc.saveProfile(await withKey(profile));
                revisions.set(saved.id, saved.revision);
                if (profile.privateKeySelection === keySelectionId) privateKey = undefined;
                return saved;
            },
            testConnection: async profile => nc.testConnection(await withKey(profile)),
            deleteProfile: profileId => nc.deleteProfile({ profileId, revision: revisions.get(profileId) }),
            async saveRpcReply({ token, suggestedName }) {
                const result = await nc.saveRpcReply({ token, suggestedName });
                if (typeof result.content === 'string') return downloadXml(result.content, suggestedName);
                return result;
            }
        })
    };
    const generations = { runtime: 0, session: 0, summary: 0 };
    return {
        isMonitor: () => edits() || notifications(),
        scope: () => (edits() ? router.currentRoute.value.fullPath : 'netconf-notifications'),
        async snapshot() {
            const version = { ...generations };
            if (notifications()) return { version, history: await nc.getNotificationHistory() };
            const runtime = await models.getRuntimeState();
            const profileId = edits() ? router.currentRoute.value.query.profileId : runtime.activeProfileId;
            const session = profileId ? await nc.getSessionState(profileId) : null;
            const summary = edits() ? null : await nc.getNotificationSummary();
            return { version, runtime, session, summary };
        },
        resync({ runtime, session, summary, history, version }) {
            if (history) hydrateNetconfNotificationHistory(history);
            if (runtime && version.runtime === generations.runtime) EventBus.emit(YANG_EVENT.RUNTIME_CHANGED, runtime);
            if (session && version.runtime === generations.runtime && version.session === generations.session)
                EventBus.emit(YANG_EVENT.SESSION_EVENT, session);
            if (summary && version.summary === generations.summary)
                EventBus.emit(YANG_EVENT.NOTIFICATION_SUMMARY, summary);
        },
        handleEvent(frame) {
            if (frame.type === YANG_EVENT.RUNTIME_CHANGED) generations.runtime++;
            if (frame.type === YANG_EVENT.SESSION_EVENT) generations.session++;
            if (frame.type === YANG_EVENT.NOTIFICATION_SUMMARY) generations.summary++;
            EventBus.emit(frame.type, { status: 'success', data: frame.data });
        },
        reset() {
            selection = [];
            privateKey = undefined;
            revisions.clear();
            resetNetconfNotificationHistory();
        },
        dispose
    };
}
