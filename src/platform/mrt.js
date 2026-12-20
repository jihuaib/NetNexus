const BYTES_PER_MIB = 1024 * 1024;
const MAX_INLINE_MRT_MIB = 32;
const MAX_UPLOAD_GIB = 2;
const GZIP_MAGIC = [0x1f, 0x8b];
const DOWNLOAD_URL_LIFETIME_MS = 30000;

// Accept files selected by the user, never paths to files on the server.
export function mrtFiles(api) {
    let selected;
    return {
        selectMrtFile({ returnFile = false } = {}) {
            return new Promise(resolve => {
                const input = document.createElement('input');
                input.type = 'file';
                input.oncancel = () => resolve(null);
                input.onchange = () => {
                    const file = input.files[0];
                    // A kept-alive import dialog owns its File. Only legacy callers
                    // using a name need the shared picker to retain a reference.
                    if (!returnFile && file) selected = file;
                    resolve(returnFile ? file : file?.name);
                };
                input.click();
            });
        },
        async importRouteViewsData(source, limit, addressFamily) {
            if (typeof source === 'string' && source.startsWith('builtin:')) {
                return api.importRouteViewsData(source, limit, addressFamily);
            }
            const file = source instanceof File ? source : selected?.name === source ? selected : null;
            if (!file) throw new Error('请重新选择本地 MRT 文件');
            if (file.size > MAX_UPLOAD_GIB * 1024 * BYTES_PER_MIB) {
                throw new Error(`MRT 文件大小不能超过 ${MAX_UPLOAD_GIB} GiB`);
            }
            // A small gzip can expand far beyond the inline decoder's budget.
            // Read only the signature and let fetch stream the original File.
            const signature = new Uint8Array(await file.slice(0, GZIP_MAGIC.length).arrayBuffer());
            if (
                file.size > MAX_INLINE_MRT_MIB * BYTES_PER_MIB ||
                GZIP_MAGIC.every((byte, i) => signature[i] === byte)
            ) {
                return api.importRouteViewsData(file, limit, addressFamily);
            }
            const base64 = await new Promise((resolve, reject) => {
                const reader = new FileReader();
                reader.onerror = () => reject(reader.error);
                reader.onload = () => resolve(reader.result.split(',')[1]);
                reader.readAsDataURL(file);
            });
            return api.importRouteViewsData({ base64 }, limit, addressFamily);
        },
        async exportMrt(options) {
            const result = await api.exportMrt(options);
            if (result.canceled || result.filePath) return result;
            const { base64, fileName, routeCount } = result;
            const bytes = Uint8Array.from(atob(base64), c => c.charCodeAt(0));
            const link = document.createElement('a');
            link.download = fileName;
            link.href = URL.createObjectURL(new Blob([bytes], { type: 'application/octet-stream' }));
            link.click();
            setTimeout(() => URL.revokeObjectURL(link.href), DOWNLOAD_URL_LIFETIME_MS);
            return { routeCount, filePath: fileName };
        },
        openExternal(url) {
            if (url === 'https://archive.routeviews.org/') window.open(url, '_blank', 'noopener,noreferrer');
        }
    };
}
