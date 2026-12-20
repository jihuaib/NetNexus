export const API_BASE = '/api/v2';

const HTTP_UNAUTHORIZED = 401;
const HTTP_CONFLICT = 409;
const HTTP_PRECONDITION_FAILED = 412;
const REQUEST_TIMEOUT_MS = 10000;
const LONG_OPERATION_TIMEOUT_MS = 120000;
// Allow 30 min for RPKI processing or 10 min upload + 20 min parsing for MRT.
const ROUTING_IMPORT_TIMEOUT_MS = 30 * 60 * 1000 + LONG_OPERATION_TIMEOUT_MS;
// A multi-module MIB compile and a network WALK can outlive a normal request.
const YANG_OPERATION_TIMEOUT_MS = 30 * 60 * 1000 + REQUEST_TIMEOUT_MS;
const SNMP_OPERATION_TIMEOUT_MS = 30 * 60 * 1000 + REQUEST_TIMEOUT_MS;
// Allow the HTTP tool's maximum server-side timeout plus time for the response.
const HTTP_TOOL_MAX_TIMEOUT_MS = 600000;
const HTTP_TOOL_TIMEOUT_MS = HTTP_TOOL_MAX_TIMEOUT_MS + REQUEST_TIMEOUT_MS;

export function isRevisionConflict(error) {
    return error.status === HTTP_CONFLICT || error.status === HTTP_PRECONDITION_FAILED;
}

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
            path.startsWith('/desktop/wireshark') ||
            path === '/transfers/directory' ||
            path.startsWith('/grpc/') ||
            path.startsWith('/bgp/mrt/') ||
            path.startsWith('/bgp/routes/') ||
            path.startsWith('/bmp/') ||
            path.startsWith('/rpki/') ||
            path.startsWith('/tools/');
        const upload = body instanceof Blob;
        const timeout =
            path.startsWith('/yang/') || path.startsWith('/netconf/')
                ? YANG_OPERATION_TIMEOUT_MS
                : path.startsWith('/snmp/mibs/') || path.startsWith('/snmp/query/')
                  ? SNMP_OPERATION_TIMEOUT_MS
                  : upload && (path.startsWith('/rpki/') || path.startsWith('/bgp/mrt/stream?'))
                    ? ROUTING_IMPORT_TIMEOUT_MS
                    : path === '/tools/http/request'
                      ? HTTP_TOOL_TIMEOUT_MS
                      : longOperation
                        ? LONG_OPERATION_TIMEOUT_MS
                        : REQUEST_TIMEOUT_MS;
        const timer = setTimeout(() => controller.abort(), timeout);
        try {
            const response = await fetch(API_BASE + path, {
                method,
                signal: controller.signal,
                cache: 'no-store',
                redirect: 'error',
                headers: {
                    ...(credential ? { Authorization: 'Bearer ' + credential } : {}),
                    ...(body ? { 'Content-Type': 'application/json' } : {}),
                    ...headers
                },
                body: upload ? body : JSON.stringify(body)
            });
            if (credential !== token) throw new Error('会话已切换');
            if (response.status === HTTP_UNAUTHORIZED && credential) expire();
            const result = await response.json();
            if (!response.ok || result.status !== 'success') {
                const error = new Error(result.msg || '请求失败（' + response.status + '）');
                error.status = response.status;
                error.code = result.data?.code;
                error.details = result.data?.details || result.data;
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
