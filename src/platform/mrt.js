// Accept files selected by the user, never paths to files on the server.
export function mrtFiles(api) {
    let selected;
    return {
        selectMrtFile() {
            return new Promise(resolve => {
                const input = document.createElement('input');
                input.type = 'file';
                input.oncancel = () => resolve(null);
                input.onchange = () => {
                    selected = input.files[0];
                    resolve(selected?.name);
                };
                input.click();
            });
        },
        async importRouteViewsData(name, limit, addressFamily) {
            if (name.startsWith('builtin:')) return api.importRouteViewsData(name, limit, addressFamily);
            if (!selected || selected.name !== name) throw new Error('请重新选择本地 MRT 文件');
            if (selected.size > 32 * 1024 * 1024) throw new Error('MRT 文件大小不能超过 32 MiB');
            const base64 = await new Promise((resolve, reject) => {
                const reader = new FileReader();
                reader.onerror = () => reject(reader.error);
                reader.onload = () => resolve(reader.result.split(',')[1]);
                reader.readAsDataURL(selected);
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
            setTimeout(() => URL.revokeObjectURL(link.href), 30000);
            return { routeCount, filePath: fileName };
        },
        openExternal(url) {
            if (url === 'https://archive.routeviews.org/') window.open(url, '_blank', 'noopener,noreferrer');
        }
    };
}
