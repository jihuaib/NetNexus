const sessionKey = 'netnexus.session';

export function createHttpSession(onExpire) {
    let token = '';

    function expire() {
        sessionStorage.removeItem(sessionKey);
        token = '';
        onExpire();
    }

    async function request(path, method = 'GET', body, headers = {}) {
        const credential = token;
        const controller = new AbortController();
        const longOperation =
            path === '/transfers/directory' ||
            path.startsWith('/bgp/mrt/') ||
            path.startsWith('/bgp/routes/') ||
            path.startsWith('/bmp/') ||
            path.startsWith('/tools/');
        const timeout = path === '/tools/http/request' ? 610000 : longOperation ? 120000 : 10000;
        const timer = setTimeout(() => controller.abort(), timeout);
        try {
            const response = await fetch('/api/v2' + path, {
                method,
                signal: controller.signal,
                cache: 'no-store',
                redirect: 'error',
                headers: {
                    ...(credential ? { Authorization: 'Bearer ' + credential } : {}),
                    ...(body ? { 'Content-Type': 'application/json' } : {}),
                    ...headers
                },
                body: JSON.stringify(body)
            });
            if (credential !== token) throw new Error('会话已切换');
            if (response.status === 401 && credential) expire();
            const result = await response.json();
            if (!response.ok || result.status !== 'success') {
                const error = new Error(result.msg || '请求失败（' + response.status + '）');
                error.status = response.status;
                throw error;
            }
            return result.data;
        } finally {
            clearTimeout(timer);
        }
    }

    async function authenticate(code) {
        if (code) {
            sessionStorage.removeItem(sessionKey);
            token = '';
            token = (await request('/session', 'POST', { code })).token;
            sessionStorage.setItem(sessionKey, token);
        } else {
            token = sessionStorage.getItem(sessionKey);
        }
        return Boolean(token);
    }

    return {
        request,
        authenticate,
        get token() {
            return token;
        }
    };
}
