const fs = require('fs');
const os = require('os');
const path = require('path');
const { getEnvironmentData, setEnvironmentData, threadId } = require('worker_threads');

const LOG_FILE_SETTINGS_ENV = 'NETNEXUS_LOG_FILE_SETTINGS';
const LOG_FILE_SETTINGS_MESSAGE = 'netnexus:log-file-settings';
const FILE_LOCK_KEY = 'netnexus:log-file-locks';
const FILE_LOCK_SLOTS = 256;
let sharedLocks = getEnvironmentData(FILE_LOCK_KEY);
if (!(sharedLocks instanceof SharedArrayBuffer)) {
    sharedLocks = new SharedArrayBuffer(FILE_LOCK_SLOTS * Int32Array.BYTES_PER_ELEMENT);
    setEnvironmentData(FILE_LOCK_KEY, sharedLocks);
}
const fileLocks = new Int32Array(sharedLocks);
const heldLocks = new Set();

process.on('worker', worker => {
    const owner = worker.threadId + 1;
    worker.once('exit', () => {
        for (let slot = 0; slot < fileLocks.length; slot += 1) {
            if (Atomics.compareExchange(fileLocks, slot, owner, 0) === owner) Atomics.notify(fileLocks, slot);
        }
    });
});

function withFileLock(file, action) {
    let filePath = path.resolve(file.path);
    if (process.platform === 'win32') filePath = filePath.toLowerCase();
    let hash = 0;
    for (let index = 0; index < filePath.length; index += 1) hash = (hash * 31 + filePath.charCodeAt(index)) | 0;
    const slot = (hash >>> 0) % FILE_LOCK_SLOTS;
    if (heldLocks.has(slot)) return action();

    const deadline = Date.now() + 100;
    while (Atomics.compareExchange(fileLocks, slot, 0, threadId + 1) !== 0) {
        const remaining = deadline - Date.now();
        if (remaining <= 0) {
            // A worker can be terminated during a write. Logging must never
            // wait indefinitely for its lock or stop a protocol operation.
            reportFileError(file, new Error('Timed out waiting to write the log file'));
            return;
        }
        const owner = Atomics.load(fileLocks, slot);
        if (owner !== 0) Atomics.wait(fileLocks, slot, owner, remaining);
    }
    heldLocks.add(slot);
    try {
        return action();
    } finally {
        heldLocks.delete(slot);
        if (Atomics.compareExchange(fileLocks, slot, threadId + 1, 0) === threadId + 1) Atomics.notify(fileLocks, slot);
    }
}

function archivePath(filePath, index) {
    const { dir, name, ext } = path.parse(filePath);
    return path.join(dir, `${name}.${index}${ext}`);
}

function listArchives(filePath) {
    const { dir, name, ext } = path.parse(filePath);
    const escape = value => value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const pattern = new RegExp(`^${escape(name)}\\.([1-9]\\d*)${escape(ext)}$`);
    try {
        return fs
            .readdirSync(dir)
            .map(fileName => {
                const match = fileName.match(pattern);
                return match ? { path: path.join(dir, fileName), index: Number(match[1]) } : null;
            })
            .filter(Boolean)
            .sort((a, b) => a.index - b.index);
    } catch (error) {
        if (error.code === 'ENOENT') return [];
        throw error;
    }
}

function removeFile(filePath) {
    try {
        fs.unlinkSync(filePath);
    } catch (error) {
        if (error.code !== 'ENOENT') throw error;
    }
}

function pruneArchives(filePath, maxFiles) {
    const { dir, name, ext } = path.parse(filePath);
    const legacyPath = path.join(dir, `${name}.old${ext}`);
    const archives = listArchives(filePath);

    // The previous electron-log policy used one .old file. Preserve it when
    // upgrading, after any numbered archives already managed by this policy.
    if (fs.existsSync(legacyPath)) {
        const index = archives.length ? archives[archives.length - 1].index + 1 : 1;
        if (index < maxFiles) {
            fs.renameSync(legacyPath, archivePath(filePath, index));
        } else {
            removeFile(legacyPath);
        }
    }
    archives.filter(archive => archive.index >= maxFiles).forEach(archive => removeFile(archive.path));
}

function rotateFile(file, maxFiles) {
    const filePath = file.toString();
    pruneArchives(filePath, maxFiles);
    if (maxFiles === 1) {
        file.clear();
        return;
    }
    removeFile(archivePath(filePath, maxFiles - 1));
    for (let index = maxFiles - 2; index >= 1; index -= 1) {
        const sourcePath = archivePath(filePath, index);
        if (fs.existsSync(sourcePath)) fs.renameSync(sourcePath, archivePath(filePath, index + 1));
    }
    fs.renameSync(filePath, archivePath(filePath, 1));
}

function reportFileError(file, error) {
    // Logging must remain best-effort, even if an application's error listener
    // fails while reporting an unavailable log directory.
    try {
        file.emit('error', error, file);
    } catch (_error) {
        // The protocol operation must still be allowed to complete.
    }
}

function configureFileTransport(transport, initialSettings) {
    let settings = initialSettings;
    const files = new Map();
    transport.sync = true;

    transport.archiveLogFn = file => {
        try {
            rotateFile(file, settings.logMaxFiles);
        } catch (error) {
            // Match electron-log's bounded fallback when an archive cannot move.
            reportFileError(file, error);
            try {
                file.crop(Math.min(Math.round(transport.maxSize / 4), 256 * 1024));
            } catch (cropError) {
                reportFileError(file, cropError);
            }
        }
    };
    transport.transforms.push(({ data, message }) => {
        const file = transport.getFile(message);
        if (!files.has(file.path)) {
            files.set(file.path, file);
            try {
                pruneArchives(file.path, settings.logMaxFiles);
            } catch (error) {
                reportFileError(file, error);
            }
        }
        // Rotate before a new record crosses the threshold. An individual
        // oversized record stays intact and is archived before the next record.
        const size = Buffer.byteLength(String(data) + os.EOL, transport.writeOptions.encoding);
        if (file.size > 0 && file.size + size > transport.maxSize) {
            transport.archiveLogFn(file);
            file.reset();
        }
        return data;
    });

    function update(nextSettings) {
        settings = nextSettings;
        transport.maxSize = settings.logMaxSizeMb * 1024 * 1024;
        transport.maxFiles = settings.logMaxFiles;
        for (const [filePath, file] of files) {
            withFileLock(file, () => {
                try {
                    pruneArchives(filePath, settings.logMaxFiles);
                } catch (error) {
                    reportFileError(file, error);
                }
            });
        }
    }
    update(settings);
    // All writers in a process inherit the same mutex through worker environment
    // data. Refresh electron-log's per-isolate size cache while holding it, and
    // keep rotation and the complete synchronous append in one critical section.
    const wrappedTransport = new Proxy(transport, {
        apply(target, thisArg, args) {
            const file = target.getFile(args[0]);
            return withFileLock(file, () => {
                file.reset();
                return Reflect.apply(target, thisArg, args);
            });
        }
    });
    return { transport: wrappedTransport, update };
}

module.exports = {
    LOG_FILE_SETTINGS_ENV,
    LOG_FILE_SETTINGS_MESSAGE,
    configureFileTransport
};
