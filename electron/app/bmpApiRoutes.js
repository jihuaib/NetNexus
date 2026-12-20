const { MAX_AFI, MAX_SAFI } = require('../utils/bgp/bgpWire');
const BmpConst = require('../const/bmpConst');
const BgpConst = require('../const/bgpConst');
const { DEFAULT_API_SETTINGS } = require('../const/apiConst');

const BGP_ADDR_FAMILY_VALUES = new Set(Object.values(BgpConst.BGP_ADDR_FAMILY));
const BMP_RIB_TYPE_VALUES = new Set(Object.values(BmpConst.BMP_BGP_RIB_TYPE));
const BMP_ROUTE_STATE_VALUES = new Set(Object.values(BmpConst.BMP_ROUTE_STATE_FILTER));
const HTTP_BAD_REQUEST = 400;
const HTTP_CONFLICT = 409;
const ASCII_CONTROL_MAX = 31;
const ASCII_DELETE = 127;

const PORT_RANGE = { min: 0, max: 65535 };
const ASN_RANGE = { min: 0, max: 0xffffffff };
const TYPE_CODE_RANGE = { min: 0, max: 0xff };
const ADDRESS_FAMILY_RANGE = { min: 1, max: 0xffff };

const FIRST_PAGE = 1;
const MAX_PAGE = 1000000;
const MIN_PAGE_SIZE = 1;
const DEFAULT_PAGE_SIZE = 20;
const DEFAULT_MAX_STRING_LENGTH = 256;
const ADDRESS_MAX_LENGTH = 128;
const RD_MAX_LENGTH = 128;
const RAW_RD_MAX_LENGTH = 32;
const ROUTE_STATE_MAX_LENGTH = 16;
const PREFIX_MAX_LENGTH = 128;
const CURSOR_MAX_LENGTH = 512;
const PERSISTED_ID_MAX_LENGTH = 64;
const FILTER_NAME_MAX_LENGTH = 32;
const ROUTE_KEY_MAX_LENGTH = 256 * 1024;
const ROUTE_QUERY_MAX_BODY_BYTES = 512 * 1024;

class ParameterError extends Error {
    constructor(message, data = null) {
        super(message);
        this.parameterError = true;
        this.data = data;
    }
}

function apiError(code, msg, data = null, httpStatus = HTTP_BAD_REQUEST) {
    return {
        status: 'error',
        code,
        msg,
        data,
        httpStatus
    };
}

function isPlainObject(value) {
    return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function readObject(parent, key) {
    const value = parent[key];
    if (!isPlainObject(value)) {
        throw new ParameterError(`${key}必须是对象`);
    }
    return value;
}

function hasControlCharacter(text) {
    for (let i = 0; i < text.length; i += 1) {
        const code = text.charCodeAt(i);
        if (code <= ASCII_CONTROL_MAX || code === ASCII_DELETE) {
            return true;
        }
    }
    return false;
}

function readString(parent, key, options = {}) {
    const { required = true, maxLength = DEFAULT_MAX_STRING_LENGTH, allowEmpty = false } = options;
    const value = parent[key];
    if (value === undefined || value === null) {
        if (!required) {
            return '';
        }
        throw new ParameterError(`${key}不能为空`);
    }

    const text = String(value).trim();
    if (!allowEmpty && text.length === 0) {
        throw new ParameterError(`${key}不能为空`);
    }
    if (text.length > maxLength) {
        throw new ParameterError(`${key}长度不能超过${maxLength}`);
    }
    if (hasControlCharacter(text)) {
        throw new ParameterError(`${key}不能包含控制字符`);
    }
    return text;
}

function readInteger(parent, key, options = {}) {
    const {
        required = true,
        min = Number.MIN_SAFE_INTEGER,
        max = Number.MAX_SAFE_INTEGER,
        defaultValue = null
    } = options;
    const value = parent[key];
    if (value === undefined || value === null || value === '') {
        if (!required) {
            return defaultValue;
        }
        throw new ParameterError(`${key}不能为空`);
    }

    const number = Number(value);
    if (!Number.isInteger(number) || number < min || number > max) {
        throw new ParameterError(`${key}必须是${min}到${max}之间的整数`);
    }
    return number;
}

function readOptionalBoolean(parent, key) {
    const value = parent[key];
    if (value === undefined || value === null) {
        return undefined;
    }
    if (typeof value !== 'boolean') {
        throw new ParameterError(`${key}必须是布尔值`);
    }
    return value;
}

function normalizeClient(value) {
    if (!isPlainObject(value)) {
        throw new ParameterError('client必须是对象');
    }

    return {
        localIp: readString(value, 'localIp', { maxLength: ADDRESS_MAX_LENGTH }),
        localPort: readInteger(value, 'localPort', PORT_RANGE),
        remoteIp: readString(value, 'remoteIp', { maxLength: ADDRESS_MAX_LENGTH }),
        remotePort: readInteger(value, 'remotePort', PORT_RANGE)
    };
}

function normalizeSession(value) {
    if (!isPlainObject(value)) {
        throw new ParameterError('session必须是对象');
    }

    return {
        sessionType: readInteger(value, 'sessionType', TYPE_CODE_RANGE),
        sessionRd: readString(value, 'sessionRd', { maxLength: RD_MAX_LENGTH }),
        sessionRdRaw: readString(value, 'sessionRdRaw', { required: false, maxLength: RAW_RD_MAX_LENGTH }) || null,
        sessionIp: readString(value, 'sessionIp', { maxLength: ADDRESS_MAX_LENGTH }),
        sessionAs: readInteger(value, 'sessionAs', ASN_RANGE)
    };
}

function normalizeInstance(value) {
    if (!isPlainObject(value)) {
        throw new ParameterError('instance必须是对象');
    }

    const addrFamilyType = readInteger(value, 'addrFamilyType', ADDRESS_FAMILY_RANGE);
    if (!BGP_ADDR_FAMILY_VALUES.has(addrFamilyType)) {
        throw new ParameterError('addrFamilyType不支持');
    }

    return {
        instanceType: readInteger(value, 'instanceType', TYPE_CODE_RANGE),
        instanceRd: readString(value, 'instanceRd', { maxLength: RD_MAX_LENGTH }),
        instanceRdRaw: readString(value, 'instanceRdRaw', { required: false, maxLength: RAW_RD_MAX_LENGTH }) || null,
        addrFamilyType
    };
}

function normalizeRouteQuery(body, settings) {
    const af = readInteger(body, 'af', ADDRESS_FAMILY_RANGE);
    if (!BGP_ADDR_FAMILY_VALUES.has(af)) {
        throw new ParameterError('af不支持');
    }

    const ribType = readInteger(body, 'ribType', TYPE_CODE_RANGE);
    if (!BMP_RIB_TYPE_VALUES.has(ribType)) {
        throw new ParameterError('ribType不支持');
    }

    return {
        client: normalizeClient(readObject(body, 'client')),
        session: normalizeSession(readObject(body, 'session')),
        af,
        ribType,
        ...normalizePageFilter(body, settings)
    };
}

function normalizePageFilter(body, settings) {
    const maxPageSize = Math.max(MIN_PAGE_SIZE, Number(settings.maxPageSize) || DEFAULT_API_SETTINGS.maxPageSize);
    const page = readInteger(body, 'page', {
        required: false,
        min: FIRST_PAGE,
        max: MAX_PAGE,
        defaultValue: FIRST_PAGE
    });
    const pageSize = readInteger(body, 'pageSize', {
        required: false,
        min: MIN_PAGE_SIZE,
        max: maxPageSize,
        defaultValue: Math.min(DEFAULT_PAGE_SIZE, maxPageSize)
    });
    const routeState =
        readString(body, 'routeState', {
            required: false,
            maxLength: ROUTE_STATE_MAX_LENGTH,
            allowEmpty: true
        }) || BmpConst.BMP_ROUTE_STATE_FILTER.ACTIVE;
    if (!BMP_ROUTE_STATE_VALUES.has(routeState)) {
        throw new ParameterError('routeState不支持');
    }

    const prefixFilter = readString(body, 'prefixFilter', {
        required: false,
        maxLength: PREFIX_MAX_LENGTH,
        allowEmpty: true
    });

    return {
        page,
        pageSize,
        routeState,
        prefixFilter
    };
}

function normalizeInstanceRouteQuery(body, settings) {
    return {
        client: normalizeClient(readObject(body, 'client')),
        instance: normalizeInstance(readObject(body, 'instance')),
        ...normalizePageFilter(body, settings)
    };
}

function normalizeRouteDetailQuery(body) {
    const af = readInteger(body, 'af', ADDRESS_FAMILY_RANGE);
    if (!BGP_ADDR_FAMILY_VALUES.has(af)) {
        throw new ParameterError('af不支持');
    }

    const ribType = readInteger(body, 'ribType', TYPE_CODE_RANGE);
    if (!BMP_RIB_TYPE_VALUES.has(ribType)) {
        throw new ParameterError('ribType不支持');
    }

    return {
        client: normalizeClient(readObject(body, 'client')),
        session: normalizeSession(readObject(body, 'session')),
        af,
        ribType,
        routeKey: readString(body, 'routeKey', { maxLength: ROUTE_KEY_MAX_LENGTH })
    };
}

function normalizeInstanceRouteDetailQuery(body) {
    return {
        client: normalizeClient(readObject(body, 'client')),
        instance: normalizeInstance(readObject(body, 'instance')),
        routeKey: readString(body, 'routeKey', { maxLength: ROUTE_KEY_MAX_LENGTH })
    };
}

function normalizePersistenceQuery(body, settings, includeState = true) {
    if (!isPlainObject(body)) {
        throw new ParameterError('请求体必须是对象');
    }
    const pageFilter = normalizePageFilter(
        {
            ...body,
            routeState: includeState ? body.routeState : BmpConst.BMP_ROUTE_STATE_FILTER.ALL,
            prefixFilter: body.prefix || body.prefixFilter || ''
        },
        settings
    );
    const optionalString = (key, maxLength = DEFAULT_MAX_STRING_LENGTH) =>
        readString(body, key, { required: false, allowEmpty: true, maxLength }) || undefined;
    const optionalInteger = (key, min, max) =>
        readInteger(body, key, { required: false, min, max, defaultValue: undefined });

    return {
        page: pageFilter.page,
        pageSize: pageFilter.pageSize,
        cursor: optionalString('cursor', CURSOR_MAX_LENGTH),
        includeTotal: readOptionalBoolean(body, 'includeTotal'),
        routeState: includeState ? pageFilter.routeState : undefined,
        prefix: pageFilter.prefixFilter || undefined,
        sourceId: optionalString('sourceId', PERSISTED_ID_MAX_LENGTH),
        scopeId: optionalString('scopeId', PERSISTED_ID_MAX_LENGTH),
        routeId: optionalString('routeId', PERSISTED_ID_MAX_LENGTH),
        routeKey: optionalString('routeKey', ROUTE_KEY_MAX_LENGTH),
        scopeKind: optionalString('scopeKind', FILTER_NAME_MAX_LENGTH),
        ribType: optionalString('ribType', FILTER_NAME_MAX_LENGTH),
        eventType: optionalString('eventType', FILTER_NAME_MAX_LENGTH),
        afi: optionalInteger('afi', 0, MAX_AFI),
        safi: optionalInteger('safi', 0, MAX_SAFI),
        fromMs: optionalInteger('fromMs', 0, Number.MAX_SAFE_INTEGER),
        toMs: optionalInteger('toMs', 0, Number.MAX_SAFE_INTEGER)
    };
}

function requireBmpRunning(bmpApp) {
    if (!bmpApp.getBmpRunning()) {
        return apiError('BMP_NOT_RUNNING', 'BMP未启动', null, HTTP_CONFLICT);
    }
    return null;
}

async function runBmpQuery(bmpApp, query) {
    const runningError = requireBmpRunning(bmpApp);
    if (runningError) {
        return runningError;
    }

    try {
        const result = await query();
        if (result && result.status === 'success' && result.msg === 'BMP未启动') {
            return apiError('BMP_NOT_RUNNING', 'BMP未启动', null, HTTP_CONFLICT);
        }
        return result;
    } catch (error) {
        return apiError('BMP_QUERY_FAILED', error.message || '查询失败');
    }
}

function wrap(handler) {
    return async context => {
        try {
            return await handler(context);
        } catch (error) {
            if (error && error.parameterError) {
                return apiError('INVALID_PARAMETER', error.message, error.data);
            }
            throw error;
        }
    };
}

function createBmpApiRoutes(bmpApp) {
    return [
        {
            method: 'GET',
            path: '/api/v1/bmp/status',
            handler: wrap(async () => ({
                status: 'success',
                msg: '获取BMP状态成功',
                data: {
                    running: bmpApp.getBmpRunning()
                }
            }))
        },
        {
            method: 'GET',
            path: '/api/v1/bmp/clients',
            handler: wrap(async () => runBmpQuery(bmpApp, () => bmpApp.queryClientList()))
        },
        {
            method: 'POST',
            path: '/api/v1/bmp/sessions',
            handler: wrap(async ({ body }) => {
                const client = normalizeClient(readObject(body, 'client'));
                return runBmpQuery(bmpApp, () => bmpApp.queryBgpSessions(client));
            })
        },
        {
            method: 'POST',
            path: '/api/v1/bmp/instances',
            handler: wrap(async ({ body }) => {
                const client = normalizeClient(readObject(body, 'client'));
                return runBmpQuery(bmpApp, () => bmpApp.queryBgpInstances(client));
            })
        },
        {
            method: 'POST',
            path: '/api/v1/bmp/routes',
            handler: wrap(async ({ body, settings }) => {
                const payload = normalizeRouteQuery(body, settings);
                return runBmpQuery(bmpApp, () => bmpApp.queryBgpRoutes(payload));
            })
        },
        {
            method: 'POST',
            path: '/api/v1/bmp/routes/detail',
            maxBodyBytes: ROUTE_QUERY_MAX_BODY_BYTES,
            handler: wrap(async ({ body }) => {
                const payload = normalizeRouteDetailQuery(body);
                return runBmpQuery(bmpApp, () => bmpApp.queryBgpRouteDetail(payload));
            })
        },
        {
            method: 'POST',
            path: '/api/v1/bmp/instances/routes',
            handler: wrap(async ({ body, settings }) => {
                const payload = normalizeInstanceRouteQuery(body, settings);
                return runBmpQuery(bmpApp, () => bmpApp.queryBgpInstanceRoutes(payload));
            })
        },
        {
            method: 'POST',
            path: '/api/v1/bmp/instances/routes/detail',
            maxBodyBytes: ROUTE_QUERY_MAX_BODY_BYTES,
            handler: wrap(async ({ body }) => {
                const payload = normalizeInstanceRouteDetailQuery(body);
                return runBmpQuery(bmpApp, () => bmpApp.queryBgpInstanceRouteDetail(payload));
            })
        },
        {
            method: 'POST',
            path: '/api/v1/bmp/statistics/session',
            handler: wrap(async ({ body }) => {
                const client = normalizeClient(readObject(body, 'client'));
                return runBmpQuery(bmpApp, () => bmpApp.queryBgpStatisticsReports(client));
            })
        },
        {
            method: 'POST',
            path: '/api/v1/bmp/statistics/instance',
            handler: wrap(async ({ body }) => {
                const client = normalizeClient(readObject(body, 'client'));
                return runBmpQuery(bmpApp, () => bmpApp.queryBgpInstanceStatisticsReports(client));
            })
        },
        {
            method: 'GET',
            path: '/api/v1/bmp/persistence/status',
            handler: wrap(async () => bmpApp.queryPersistenceStatus())
        },
        {
            method: 'POST',
            path: '/api/v1/bmp/persistence/routes',
            maxBodyBytes: ROUTE_QUERY_MAX_BODY_BYTES,
            handler: wrap(async ({ body, settings }) => {
                const payload = normalizePersistenceQuery(body, settings, true);
                return bmpApp.queryPersistedRoutes(payload);
            })
        }
    ];
}

module.exports = createBmpApiRoutes;
