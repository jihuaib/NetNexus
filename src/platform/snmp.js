import { inject, ref } from 'vue';
import { isRevisionConflict } from '../transport/session';
import { viewApi } from './viewApi';
import { openSnmpMonitor } from './windows';

const UPLOAD_BATCH_BYTES = 1024 * 1024;
const MAX_SOURCE_BYTES = 16 * 1024 * 1024;
const STORED_SECRET = '••••••••';

// A selection grants read access only to these files. Neither the web server
// nor the worker can traverse an arbitrary path supplied by a browser.
function chooseMibs(directory) {
    return new Promise((resolve, reject) => {
        const input = document.createElement('input');
        input.type = 'file';
        input.multiple = true;
        if (directory) {
            if (!('webkitdirectory' in input)) {
                reject(new Error('此浏览器不支持目录选择，请使用导入文件'));
                return;
            }
            input.webkitdirectory = true;
        }
        input.oncancel = () => resolve([]);
        input.onchange = () => {
            const selection = [];
            for (const file of input.files) {
                const filePath = file.webkitRelativePath || file.name;
                if (filePath.split('/').some(part => part.startsWith('.'))) continue;
                if (file.name.includes('.') && !/\.(mib|my|txt)$/iu.test(file.name)) continue;
                if (file.size > MAX_SOURCE_BYTES) {
                    reject(new Error(filePath + ' 超过 16 MiB'));
                    return;
                }
                selection.push({ file, filePath });
            }
            if (input.files.length && !selection.length)
                reject(new Error('请选择 .mib、.my、.txt 或无扩展名的 MIB 文件'));
            else resolve(selection);
        };
        input.click();
    });
}

async function upload(client, files) {
    if (!files.length) return undefined;
    const uploadId = crypto.randomUUID();
    let batch = [];
    let bytes = 0;
    for (const { file, filePath } of files) {
        if (batch.length && bytes + file.size > UPLOAD_BATCH_BYTES) {
            await client.upload({ uploadId, files: batch });
            batch = [];
            bytes = 0;
        }
        batch.push({ filePath, source: await file.text() });
        bytes += file.size + filePath.length;
    }
    if (batch.length) await client.upload({ uploadId, files: batch });
    return uploadId;
}

export function useSnmpStateReader() {
    const session = inject('rustSession', null);
    if (!session) return window.snmpApi?.getSnmpRuntimeState;
    return async () => ({ status: 'success', data: await session.snmp.getRuntime() });
}

export function useSnmp() {
    const session = inject('rustSession', null);
    const conflict = ref(0);
    const savedCredentials = ref([]);
    const forValidation = form => {
        const fields = { ...form };
        for (const key of savedCredentials.value) {
            if (!fields[key]) fields[key] = STORED_SECRET;
        }
        return fields;
    };
    if (!session)
        return { snmpApi: window.snmpApi, windowApi: window.windowApi, savedCredentials, forValidation, conflict };

    const client = session.snmp;
    let revision;
    let selection;
    async function select(directory) {
        const files = await chooseMibs(directory);
        const roots = [...new Set(files.map(({ filePath }) => (directory ? filePath.split('/')[0] : filePath)))];
        selection = { files, roots, directory };
        return roots;
    }

    function remember(saved) {
        revision = saved.revision;
        savedCredentials.value = saved.savedCredentials || [];
        const config = { ...saved.config };
        for (const key of savedCredentials.value) config[key] = '';
        return config;
    }

    async function edit(operation) {
        try {
            return await operation();
        } catch (error) {
            if (isRevisionConflict(error)) {
                await client.getRuntime().then(client.resync);
                conflict.value++;
                throw new Error('SNMP 配置已被其他窗口修改，正在重新加载');
            }
            throw error;
        }
    }

    const snmpApi = viewApi({
        ...client.api,
        getSnmpConfig: async () => remember(await client.config()),
        saveSnmpConfig: (payload, scope) =>
            edit(async () => {
                const input = scope === 'trap' ? { port: payload.port } : { ...payload };
                for (const key of savedCredentials.value) {
                    if (!input[key]) delete input[key];
                }
                return remember(await client.save(input, revision));
            }),
        startSnmp: () => edit(() => client.setProcess(true, revision)),
        stopSnmp: () => edit(() => client.setProcess(false, revision)),
        startSnmpTrap: () => edit(() => client.setTrap(true, revision)),
        stopSnmpTrap: () => edit(() => client.setTrap(false, revision)),
        selectMibFiles: () => select(false),
        selectMibDirectory: () => select(true),
        compileMibs: async (_paths, { force }) => {
            // Merge into the committed workspace. A cached list from this tab
            // must not remove another operator's newly imported files.
            const selected = selection;
            selection = undefined;
            if (force || !selected?.files.length) return client.compile({ force });
            const uploadId = await upload(client, selected.files);
            return client.compile({
                mode: 'append',
                uploadId,
                requestedFiles: selected.roots,
                replaceDirectories: selected.directory ? selected.roots : []
            });
        }
    });
    return {
        snmpApi,
        savedCredentials,
        conflict,
        mibRevision: client.mibRevision,
        forValidation,
        windowApi: { openMonitor: () => openSnmpMonitor(session.status.value.mode) }
    };
}
