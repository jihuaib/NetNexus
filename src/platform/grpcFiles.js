// A browser selection grants read access only to the selected files. Retain
// directory structure for import lookup, without sending paths on the host.
const MIB = 1024 * 1024;
const MAX_PROTO_BYTES = 16 * MIB;
const MAX_UPLOAD_BYTES = 64 * MIB;
const MAX_PEM_BYTES = MIB;
const DOWNLOAD_LIFETIME_MS = 30000;

function pick({ directory = false, accept = '', multiple = true }) {
    return new Promise((resolve, reject) => {
        const input = document.createElement('input');
        input.type = 'file';
        input.multiple = multiple;
        if (directory) {
            if (!('webkitdirectory' in input)) {
                reject(new Error('当前浏览器不支持目录选择，请使用文件选择'));
                return;
            }
            input.webkitdirectory = true;
        } else input.accept = accept;
        input.oncancel = () => resolve([]);
        input.onchange = () => resolve(Array.from(input.files));
        input.click();
    });
}

function protoEntry(file) {
    const path = file.webkitRelativePath || file.name;
    if (path.split('/').some(part => part.startsWith('.') || part === 'node_modules')) return false;
    if (!/\.proto$/iu.test(file.name)) return false;
    if (file.size > MAX_PROTO_BYTES) throw new Error(path + ' 超过 16 MiB');
    return true;
}

async function sources(entries) {
    let size = 0;
    const files = Object.create(null);
    for (const [path, file] of entries) {
        size += file.size;
        if (size > MAX_UPLOAD_BYTES) throw new Error('本次选择的 proto 源文件总大小超过 64 MiB');
        files[path] = await file.text();
    }
    return files;
}

export function protoSourcePicker() {
    const selected = new Map();
    const replaceDirs = new Set();
    async function select(directory) {
        const files = await pick({ directory, accept: '.proto' });
        if (!files.length) return null;
        const roots = new Set();
        const batch = new Map();
        for (const file of files) {
            const path = directory ? file.webkitRelativePath : file.name;
            const parts = segments(path || '');
            if (directory ? parts.length < 2 : parts.length !== 1) throw new Error('无效的 proto 文件路径');
            if (directory) roots.add(parts[0]);
            if (!protoEntry(file)) continue;
            if (batch.has(path)) throw new Error(`存在重名文件 ${path}，请改用目录导入以保留相对路径`);
            batch.set(path, file);
        }
        if (!directory && !batch.size) throw new Error('请选择 .proto 文件');
        // Validate the entire selection before replacing a pending snapshot. A later file pick is an explicit edit.
        if (roots.size) {
            for (const root of roots) replaceDirs.add(root);
            for (const path of selected.keys()) {
                if (path.includes('/') && roots.has(path.split('/')[0])) selected.delete(path);
            }
        }
        for (const [path, file] of batch) selected.set(path, file);
        const paths = Array.from(batch.keys());
        if (!directory) return paths;
        const directories = Array.from(roots);
        return { directory: directories[0], files: paths.sort(), replaceDirs: directories };
    }
    return {
        selectProtoDirectory: () => select(true),
        selectProtoFiles: () => select(false),
        async collect(paths, directories) {
            // A source removed from the explicit entry points may still be
            // imported from one of the selected directories.
            const requested = new Set(paths);
            const roots = new Set(directories);
            const entries = Array.from(selected).filter(
                ([path]) => requested.has(path) || (path.includes('/') && roots.has(path.split('/')[0]))
            );
            return { replaceDirs: Array.from(replaceDirs), files: await sources(entries) };
        },
        clear() {
            selected.clear();
            replaceDirs.clear();
        }
    };
}

export async function pickProject() {
    const files = await pick({ directory: true });
    if (!files.length) return null;
    const entries = new Map();
    for (const file of files) {
        const path = file.webkitRelativePath.split('/').slice(1).join('/');
        if (path === 'manifest.json' || protoEntry(file)) entries.set(path, file);
    }
    // An external project's compiler cache is untrusted. Rebuild it from source.
    if (!entries.has('manifest.json')) throw new Error('请选择包含 manifest.json 的工程目录');
    return sources(entries);
}

export async function pickDestination(mode) {
    if (mode === 'desktop') return { native: true };
    if (!window.showDirectoryPicker) return { archive: true };
    try {
        return { directory: await window.showDirectoryPicker({ mode: 'readwrite' }) };
    } catch (error) {
        if (error.name === 'AbortError') return null;
        throw error;
    }
}

function segments(path) {
    const parts = path.split('/');
    if (parts.some(part => !part || part === '.' || part === '..' || /[\\:]/u.test(part))) {
        throw new Error('工程目录包含无效的相对路径');
    }
    return parts;
}

export async function writeProject(destination, result) {
    if (destination.native) return result;
    const { name, base64, files } = result;
    if (segments(name).length !== 1) throw new Error('工程名称无效');
    if (destination.archive) {
        const bytes = Uint8Array.from(atob(base64), c => c.charCodeAt(0));
        const link = document.createElement('a');
        link.download = name + '.zip';
        link.href = URL.createObjectURL(new Blob([bytes], { type: 'application/zip' }));
        link.click();
        setTimeout(() => URL.revokeObjectURL(link.href), DOWNLOAD_LIFETIME_MS);
        return { name };
    }
    const parent = destination.directory;
    try {
        await parent.getDirectoryHandle(name);
        throw new Error('目标目录已存在，请选择其他目录');
    } catch (error) {
        if (error.name !== 'NotFoundError') throw error;
    }
    const paths = Object.keys(files).map(segments);
    const root = await parent.getDirectoryHandle(name, { create: true });
    for (const path of paths) {
        let directory = root;
        for (const part of path.slice(0, -1)) {
            directory = await directory.getDirectoryHandle(part, { create: true });
        }
        const file = await directory.getFileHandle(path.at(-1), { create: true });
        const writer = await file.createWritable();
        try {
            await writer.write(files[path.join('/')]);
            await writer.close();
        } catch (error) {
            await writer.abort().catch(() => {});
            throw error;
        }
    }
    return { name };
}

// Keep PEM data out of the reactive forms and message history. The filename
// shown in the input is informational and cannot authorize a server-side read.
export function tlsPicker() {
    const pending = new Map();
    function choose(field) {
        return async () => {
            const [file] = await pick({ multiple: false });
            if (!file) return null;
            if (file.size > MAX_PEM_BYTES || !file.size) throw new Error('请选择不超过 1 MiB 的非空 PEM 文件');
            pending.set(field, file);
            return file.name;
        };
    }
    return {
        ca: choose('tlsCa'),
        cert: choose('tlsCert'),
        key: choose('tlsKey'),
        async save(config, send) {
            const chosen = new Map(pending);
            const payload = { ...config };
            for (const [field, file] of chosen) {
                if (file.name === config[field + 'Path']) payload[field + 'Pem'] = await file.text();
            }
            const result = await send(payload);
            for (const [field, file] of chosen) {
                if (pending.get(field) === file) pending.delete(field);
            }
            return result;
        }
    };
}
