export function createProcessResourceApi(request) {
    return { getSnapshot: () => request('/processes') };
}
