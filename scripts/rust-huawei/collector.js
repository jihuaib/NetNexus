// The scenario owns device setup and recovery. The UI starts the Rust collector,
// and all of the scenario's observations come from its authenticated HTTP API.
class RustBmpController {
    constructor(app) {
        this.app = app;
    }

    async call(method, payload) {
        const { api } = this.app;
        const post = (resource, data) => api('bmp/monitor/' + resource, 'POST', data);
        switch (method) {
            case 'getClientList':
                return { status: 'success', data: await api('bmp/clients') };
            case 'getBgpSessions':
                return { status: 'success', data: await post('sessions', { client: payload }) };
            case 'getBgpInstances':
                return { status: 'success', data: await post('instances', { client: payload }) };
            case 'getBgpRoutes':
                return { status: 'success', data: await post('sessions/routes', payload) };
            case 'getBgpInstanceRoutes':
                return { status: 'success', data: await post('instances/routes', payload) };
            default:
                throw new Error('Unexpected BMP controller method: ' + method);
        }
    }

    async cleanup() {
        const { revision } = await this.app.api('bmp/config');
        await this.app.api('bmp/runtime', 'PUT', { running: false, revision });
    }
}

function gotoBmp(page, route) {
    return page.goto(new URL(route, page.url()).href);
}

module.exports = { RustBmpController, gotoBmp };
