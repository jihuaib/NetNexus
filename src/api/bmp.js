export function createBmpApi(request) {
    return {
        getSampleRoutes(page, pageSize) {
            const query = new URLSearchParams({ page, pageSize });
            return request('/bmp/sample/routes?' + query);
        }
    };
}
