const ipaddr = require('ipaddr.js');
const BgpConst = require('../../../const/bgpConst');
const {
    forEachGeneratedRouteIp,
    iterateGeneratedRouteIp,
    validateQpIpGenerationMode
} = require('./bgpRouteIpGenerator');
const {
    forEachVpnGeneratedRoute,
    forEachEvpnGeneratedRoute,
    iterateVpnRouteInputs,
    iterateEvpnRouteInputs,
    normalizeVpnRoute,
    normalizeEvpnRoute,
    applyGeneratedEvpnNlri
} = require('./bgpVpnEvpn');
const { buildNlriSequence } = require('../../../../shared/bgpNlriSequence');
const { assertNoAddPath, normalizeReporters } = require('../../../../shared/bgpUnreachability.js');
const { isEvpnPerEs } = require('../../../../shared/bgpEvpnSrv6');
const { buildAttributeRuleContext, getGeneratedAttributeValues } = require('./bgpAttributeRules');
const { iterateSrPolicyRoutes } = require('./bgpSrPolicy');
const { iterateBgpLsRouteInputs } = require('./bgpLs');

const MULTICAST_FAMILIES = [
    BgpConst.BGP_ADDR_FAMILY.IPV4_MDT,
    BgpConst.BGP_ADDR_FAMILY.IPV4_MULTICAST,
    BgpConst.BGP_ADDR_FAMILY.IPV6_MULTICAST
];
const MAX_QP_DQPN = 0xffffff;
const MAX_IPV6_INT = (1n << 128n) - 1n;
const MAX_IPV4_INT = (1n << 32n) - 1n;
const DEFAULT_MPLS_LABEL = 16;
const DEFAULT_PUBLIC_RD = '0:0';
const DEFAULT_GENERATED_PATH_ID = 0;
const MAX_PATH_ID = 0xffffffff;
const MAX_ADD_PATH_GENERATION_COUNT = 255;
const MAX_ASN = 0xffffffff;
const DEFAULT_RANDOM_AS_PATH_LENGTH = 1;

function normalizePositiveInteger(value, fallback = 0) {
    const number = Number(value);
    if (!Number.isFinite(number)) {
        return fallback;
    }

    return Math.floor(number);
}

function normalizeOptionalPositiveInteger(value, fallback = 1) {
    if (value === undefined || value === null || value === '') {
        return fallback;
    }

    return Number(value);
}

function normalizeRouteRd(rd) {
    if (rd === undefined || rd === null || rd === '') {
        return DEFAULT_PUBLIC_RD;
    }
    return `${rd}`;
}

function normalizeOptionalPathId(pathId) {
    if (pathId === undefined || pathId === null || pathId === '') {
        return null;
    }

    const numericPathId = Number(pathId);
    if (!Number.isInteger(numericPathId) || numericPathId < 0 || numericPathId > MAX_PATH_ID) {
        throw new Error(`Path ID范围为 0 ~ ${MAX_PATH_ID}`);
    }
    return numericPathId;
}

function isAddPathGenerationEnabled(config = {}) {
    return config.addPathEnabled === true || config.addPathEnabled === 'true';
}

function getAddPathGenerationCount(config = {}) {
    if (!isAddPathGenerationEnabled(config)) {
        return 1;
    }

    const addPathCount = normalizePositiveInteger(config.addPathCount, 1);
    if (!Number.isInteger(addPathCount) || addPathCount <= 0) {
        throw new Error('ADD-PATH数量必须为正整数');
    }
    if (addPathCount > MAX_ADD_PATH_GENERATION_COUNT) {
        throw new Error(`ADD-PATH数量范围为 1 ~ ${MAX_ADD_PATH_GENERATION_COUNT}`);
    }
    return addPathCount;
}

function getGeneratedUnicastPathIds(config = {}) {
    const explicitPathId = normalizeOptionalPathId(config.pathId);
    if (explicitPathId !== null) {
        return [explicitPathId];
    }

    const addPathCount = getAddPathGenerationCount(config);
    if (addPathCount <= 1) {
        return [DEFAULT_GENERATED_PATH_ID];
    }
    return Array.from({ length: addPathCount }, (_, index) => index);
}

function* iterateGeneratedUnicastRoutes(
    config,
    ipType,
    pathIds = Array.isArray(config.routes) ? [] : getGeneratedUnicastPathIds(config)
) {
    if (Array.isArray(config.routes)) {
        yield* config.routes;
        return;
    }
    const count = normalizePositiveInteger(config.count);
    const prefixCount = Math.ceil(count / pathIds.length);
    let remaining = count;
    for (const route of iterateGeneratedRouteIp(ipType, config.prefix, config.mask, prefixCount)) {
        for (const pathId of pathIds) {
            yield { ...route, rd: config.rd, pathId };
            if (--remaining === 0) return;
        }
    }
}

function isRandomAsPathEnabled(config = {}) {
    return config.randomAsPathEnabled === true || config.randomAsPathEnabled === 'true';
}

function buildRandomAsPathGenerationContext(config = {}, random = Math.random) {
    if (!isRandomAsPathEnabled(config)) return { enabled: false };

    const asMin = Number(config.asMin);
    const asMax = Number(config.asMax);
    const legacyLength = normalizePositiveInteger(config.asPathLength, DEFAULT_RANDOM_AS_PATH_LENGTH);
    const minLength = normalizePositiveInteger(config.asPathMinLength, legacyLength);
    const maxLength = normalizePositiveInteger(config.asPathMaxLength, legacyLength);
    if (!Number.isInteger(asMin) || asMin < 1 || asMin > MAX_ASN) {
        throw new Error(`起始AS范围为 1 ~ ${MAX_ASN}`);
    }
    if (!Number.isInteger(asMax) || asMax < asMin || asMax > MAX_ASN) {
        throw new Error(`结束AS范围为 ${asMin} ~ ${MAX_ASN}`);
    }
    if (!Number.isInteger(minLength) || minLength < 1 || minLength > 255) {
        throw new Error('AS Path最少AS个数范围为 1 ~ 255');
    }
    if (!Number.isInteger(maxLength) || maxLength < minLength || maxLength > 255) {
        throw new Error(`AS Path最多AS个数范围为 ${minLength} ~ 255`);
    }

    return { enabled: true, asMin, asMax, minLength, maxLength, random };
}

function getGeneratedRandomAsPath(context) {
    if (!context?.enabled) return '';
    const range = context.asMax - context.asMin + 1;
    const lengthRange = context.maxLength - context.minLength + 1;
    const lengthSample = Math.min(Math.max(Number(context.random()), 0), 1 - Number.EPSILON);
    const length = context.minLength + Math.floor(lengthSample * lengthRange);
    return Array.from({ length }, () => {
        const sample = Math.min(Math.max(Number(context.random()), 0), 1 - Number.EPSILON);
        return context.asMin + Math.floor(sample * range);
    }).join(' ');
}

function normalizeQpRouteGrowthMode(mode) {
    return Object.values(BgpConst.BGP_QP_ROUTE_GROWTH_MODE).includes(mode)
        ? mode
        : BgpConst.BGP_QP_ROUTE_GROWTH_MODE.IP_DQPN;
}

function normalizeQpBsidMode(mode) {
    return Object.values(BgpConst.BGP_QP_BSID_MODE).includes(mode) ? mode : BgpConst.BGP_QP_BSID_MODE.FIXED;
}

function normalizeLabelMode(mode) {
    return Object.values(BgpConst.BGP_LABEL_MODE).includes(mode) ? mode : BgpConst.BGP_LABEL_MODE.FIXED;
}

function normalizeSrv6SidMode(mode) {
    return Object.values(BgpConst.BGP_SRV6_SID_MODE).includes(mode) ? mode : BgpConst.BGP_SRV6_SID_MODE.FIXED;
}

function normalizeSrv6EndpointBehavior(behavior, fallback = BgpConst.BGP_SRV6_ENDPOINT_BEHAVIOR.END_DT6) {
    const value = Number(behavior);
    return Object.values(BgpConst.BGP_SRV6_ENDPOINT_BEHAVIOR).includes(value) ? value : fallback;
}

function routeGrowthIncludesIp(mode) {
    return mode === BgpConst.BGP_QP_ROUTE_GROWTH_MODE.IP || mode === BgpConst.BGP_QP_ROUTE_GROWTH_MODE.IP_DQPN;
}

function routeGrowthIncludesDqpn(mode) {
    return mode === BgpConst.BGP_QP_ROUTE_GROWTH_MODE.DQPN || mode === BgpConst.BGP_QP_ROUTE_GROWTH_MODE.IP_DQPN;
}

function ipToBigInt(ip, ipType) {
    const address = ipaddr.parse(ip);
    const expectedKind = ipType === BgpConst.IP_TYPE.IPV4 ? 'ipv4' : 'ipv6';
    if (address.kind() !== expectedKind) {
        throw new Error(ipType === BgpConst.IP_TYPE.IPV4 ? '请输入有效的IPv4地址' : '请输入有效的IPv6地址');
    }

    return address.toByteArray().reduce((result, byte) => (result << 8n) + BigInt(byte), 0n);
}

function getIpRouteStep(ipType, mask, ipStep) {
    const maxMask = ipType === BgpConst.IP_TYPE.IPV4 ? 32 : 128;
    const routeStep = mask === maxMask ? 1n : 1n << BigInt(maxMask - mask);
    return routeStep * BigInt(ipStep);
}

function ipv6ToBigInt(ip, fieldName = 'BSID') {
    const address = ipaddr.parse(ip);
    if (address.kind() !== 'ipv6') {
        throw new Error(`${fieldName}必须是IPv6地址`);
    }

    return address.toByteArray().reduce((result, byte) => (result << 8n) + BigInt(byte), 0n);
}

function bigIntToIpv6(value) {
    const bytes = [];
    for (let i = 15; i >= 0; i--) {
        bytes[i] = Number(value & 0xffn);
        value >>= 8n;
    }

    return ipaddr.fromByteArray(bytes).toString();
}

function buildLabelGenerationContext(config) {
    const count = normalizePositiveInteger(config.count, 0);
    const labelMode = normalizeLabelMode(config.labelMode);
    const labelStart = normalizePositiveInteger(config.labelStart, DEFAULT_MPLS_LABEL);

    if (labelStart < 0 || labelStart > BgpConst.BGP_MPLS_LABEL_MAX) {
        throw new Error(`标签范围为 0 ~ ${BgpConst.BGP_MPLS_LABEL_MAX}`);
    }

    let labelStep = 0;
    if (labelMode === BgpConst.BGP_LABEL_MODE.INCREMENT) {
        labelStep = normalizeOptionalPositiveInteger(config.labelStep, 1);
        if (!Number.isInteger(labelStep) || labelStep <= 0) {
            throw new Error('标签步长必须为正整数');
        }

        const lastLabel = labelStart + Math.max(count - 1, 0) * labelStep;
        if (lastLabel > BgpConst.BGP_MPLS_LABEL_MAX) {
            throw new Error('标签递增超出20bit范围');
        }
    }

    return {
        count,
        labelMode,
        labelStart,
        labelStep
    };
}

function getGeneratedLabel(context, index) {
    if (context.labelMode === BgpConst.BGP_LABEL_MODE.INCREMENT) {
        return context.labelStart + index * context.labelStep;
    }

    return context.labelStart;
}

function isSrv6Enabled(config) {
    return config.srv6Enabled === true || config.srv6Enabled === 'true';
}

function buildSrv6SidGenerationContext(config, options = {}) {
    const family = Number(config.addressFamily);
    const ipv4 = family === BgpConst.BGP_ADDR_FAMILY.IPV4_UNC || family === BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST;
    const defaultEndpointBehavior =
        options.defaultEndpointBehavior ??
        (ipv4 ? BgpConst.BGP_SRV6_ENDPOINT_BEHAVIOR.END_DT4 : BgpConst.BGP_SRV6_ENDPOINT_BEHAVIOR.END_DT6);

    if (!isSrv6Enabled(config)) {
        return {
            enabled: false,
            endpointBehavior: normalizeSrv6EndpointBehavior(config.srv6EndpointBehavior, defaultEndpointBehavior)
        };
    }

    const count = Array.isArray(config.routes) ? config.routes.length : normalizePositiveInteger(config.count, 0);
    const sidMode = normalizeSrv6SidMode(config.srv6SidMode);
    const sidBase = `${config.srv6Sid || ''}`.trim();
    if (!sidBase) {
        throw new Error('请输入SRv6 SID');
    }

    let sidBaseInt = ipv6ToBigInt(sidBase, 'SRv6 SID');
    let sidStep = 0n;
    if (sidMode === BgpConst.BGP_SRV6_SID_MODE.INCREMENT) {
        sidStep = BigInt(normalizePositiveInteger(config.srv6SidStep, 1));
        if (sidStep <= 0n) {
            throw new Error('SRv6 SID步长必须为正整数');
        }
        if (sidBaseInt + BigInt(Math.max(count - 1, 0)) * sidStep > MAX_IPV6_INT) {
            throw new Error('SRv6 SID递增超出IPv6地址范围');
        }
    }

    return {
        enabled: true,
        count,
        sidMode,
        sidBase,
        sidBaseInt,
        sidStep,
        endpointBehavior: normalizeSrv6EndpointBehavior(config.srv6EndpointBehavior, defaultEndpointBehavior)
    };
}

function getGeneratedSrv6Sid(context, index) {
    if (!context?.enabled) {
        return null;
    }

    if (context.sidMode === BgpConst.BGP_SRV6_SID_MODE.INCREMENT) {
        return bigIntToIpv6(context.sidBaseInt + BigInt(index) * context.sidStep);
    }

    return context.sidBase;
}

function applyLegacySrv6Attributes(attr, route, context, index) {
    const sid = route.srv6Sid ?? getGeneratedSrv6Sid(context, index);
    if (!sid) return;
    attr.srv6Sid = sid;
    attr.srv6EndpointBehavior = route.srv6EndpointBehavior ?? context.endpointBehavior;
}

function getQpBaseRoute(ipType, prefix, mask) {
    let baseRoute = null;
    forEachGeneratedRouteIp(ipType, prefix, mask, 1, route => {
        baseRoute = route;
    });
    if (!baseRoute) {
        throw new Error('QP路由前缀配置无效');
    }
    return baseRoute;
}

function buildQpGenerationContext(config, ipType, options = {}) {
    const requireBsid = options.requireBsid !== false;
    const routeGrowthMode = normalizeQpRouteGrowthMode(config.routeGrowthMode);
    const bsidMode = normalizeQpBsidMode(config.bsidMode);
    const growIp = routeGrowthIncludesIp(routeGrowthMode);
    const growDqpn = routeGrowthIncludesDqpn(routeGrowthMode);

    const count = normalizePositiveInteger(config.count, 0);
    if (count <= 0) {
        return { count: 0 };
    }

    const ipStep = normalizeOptionalPositiveInteger(config.ipStep, 1);
    if (growIp) {
        if (!Number.isInteger(ipStep) || ipStep <= 0) {
            throw new Error('IP步长必须为正整数');
        }
        const startIp = ipToBigInt(config.prefix, ipType);
        const mask = normalizePositiveInteger(config.mask, NaN);
        const maxMask = ipType === BgpConst.IP_TYPE.IPV4 ? 32 : 128;
        if (!Number.isInteger(mask) || mask < 1 || mask > maxMask) {
            throw new Error(ipType === BgpConst.IP_TYPE.IPV4 ? '请输入有效的IPv4掩码' : '请输入有效的IPv6掩码');
        }
        const lastIp = startIp + BigInt(count - 1) * getIpRouteStep(ipType, mask, ipStep);
        const maxIp = ipType === BgpConst.IP_TYPE.IPV4 ? MAX_IPV4_INT : MAX_IPV6_INT;
        if (lastIp > maxIp) {
            throw new Error('IP连续生成超出地址范围');
        }
    }

    const startDqpn = normalizePositiveInteger(config.startDqpn, 0);
    const dqpnStep = normalizePositiveInteger(config.dqpnStep, 1);
    if (!Number.isInteger(startDqpn) || startDqpn < 0 || startDqpn > MAX_QP_DQPN) {
        throw new Error('DQPN范围为 0 ~ 16777215（24bit）');
    }
    if (growDqpn) {
        if (!Number.isInteger(dqpnStep) || dqpnStep <= 0) {
            throw new Error('DQPN步长必须为正整数');
        }
        const lastDqpn = startDqpn + (count - 1) * dqpnStep;
        if (lastDqpn > MAX_QP_DQPN) {
            throw new Error('DQPN连续生成超出 24bit 范围');
        }
    }

    const baseRoute = growIp ? null : getQpBaseRoute(ipType, config.prefix, config.mask);
    const bsidBase = `${config.bsid || ''}`.trim();
    if (requireBsid && !bsidBase) {
        throw new Error('请输入BSID');
    }
    const resolveBsid = requireBsid || Boolean(bsidBase);
    let bsidBaseInt = null;
    let bsidStep = 0n;
    if (resolveBsid && bsidMode === BgpConst.BGP_QP_BSID_MODE.CONTINUOUS) {
        bsidBaseInt = ipv6ToBigInt(bsidBase);
        bsidStep = BigInt(normalizePositiveInteger(config.bsidStep, 1));
        if (bsidStep <= 0n) {
            throw new Error('BSID步长必须为正整数');
        }
        if (bsidBaseInt + BigInt(count - 1) * bsidStep > MAX_IPV6_INT) {
            throw new Error('BSID连续生成超出IPv6地址范围');
        }
    } else if (resolveBsid) {
        ipv6ToBigInt(bsidBase);
    }

    return {
        count,
        bsidMode,
        growIp,
        growDqpn,
        ipStep,
        startDqpn,
        dqpnStep,
        baseRoute,
        bsidBase,
        bsidBaseInt,
        bsidStep,
        resolveBsid
    };
}

function forEachQpGeneratedRoute(config, ipType, callback, options = {}) {
    validateQpIpGenerationMode(config);
    if (config.ipGenerationMode === 'rangeIncrement') throw new Error('指定范围递增QP路由请使用树属性和NLRI规则');
    const context = buildQpGenerationContext(config, ipType, options);
    if (context.count === 0 || typeof callback !== 'function') {
        return 0;
    }

    const emit = (route, index) => {
        const dqpn = context.growDqpn ? context.startDqpn + index * context.dqpnStep : context.startDqpn;
        const bsid =
            context.resolveBsid && context.bsidMode === BgpConst.BGP_QP_BSID_MODE.CONTINUOUS
                ? bigIntToIpv6(context.bsidBaseInt + BigInt(index) * context.bsidStep)
                : context.bsidBase;

        callback({ ip: route.ip, mask: route.mask, dqpn, bsid }, index);
    };

    if (context.growIp) {
        return forEachGeneratedRouteIp(ipType, config.prefix, config.mask, context.count, emit, context.ipStep);
    }

    for (let index = 0; index < context.count; index++) {
        emit(context.baseRoute, index);
    }

    return context.count;
}

function getMvpnBaseIp(config) {
    if (config.routeType === BgpConst.BGP_MVPN_ROUTE_TYPE.INTRA_AS_I_PMSI_AD) {
        return config.originatingRouterIp;
    }

    if (
        config.routeType === BgpConst.BGP_MVPN_ROUTE_TYPE.S_PMSI_AD ||
        config.routeType === BgpConst.BGP_MVPN_ROUTE_TYPE.SOURCE_ACTIVE_AD ||
        config.routeType === BgpConst.BGP_MVPN_ROUTE_TYPE.SHARED_TREE_JOIN ||
        config.routeType === BgpConst.BGP_MVPN_ROUTE_TYPE.SOURCE_TREE_JOIN
    ) {
        return config.groupIp;
    }

    return '';
}

function forEachMvpnGeneratedRoute(config, callback) {
    const ipv6 = Number(config.addressFamily) === BgpConst.BGP_ADDR_FAMILY.IPV6_MVPN;
    if (ipv6 || (Number(config.routeType) === BgpConst.BGP_MVPN_ROUTE_TYPE.LEAF_AD && config.leafRouteKey))
        config = { ...config, ...normalizeMvpnTreeInput(config, config.addressFamily) };
    const emit = ipObj => {
        const currentIp = ipObj.ip;
        let currentGroupIp = config.groupIp;
        let currentOrigRouterIp = config.originatingRouterIp;

        if (config.routeType === BgpConst.BGP_MVPN_ROUTE_TYPE.INTRA_AS_I_PMSI_AD) {
            currentOrigRouterIp = currentIp;
        } else if (
            [
                BgpConst.BGP_MVPN_ROUTE_TYPE.S_PMSI_AD,
                BgpConst.BGP_MVPN_ROUTE_TYPE.SOURCE_ACTIVE_AD,
                BgpConst.BGP_MVPN_ROUTE_TYPE.SHARED_TREE_JOIN,
                BgpConst.BGP_MVPN_ROUTE_TYPE.SOURCE_TREE_JOIN
            ].includes(config.routeType)
        ) {
            currentGroupIp = currentIp;
        }

        const route = {
            addressFamily: config.addressFamily,
            routeType: config.routeType,
            rd: config.rd,
            rt: config.rt || null,
            sourceAs: null,
            sourceIp: null,
            groupIp: null,
            originatingRouterIp: null
        };

        switch (config.routeType) {
            case BgpConst.BGP_MVPN_ROUTE_TYPE.INTRA_AS_I_PMSI_AD:
                route.originatingRouterIp = currentOrigRouterIp;
                break;
            case BgpConst.BGP_MVPN_ROUTE_TYPE.INTER_AS_I_PMSI_AD:
                route.sourceAs = config.sourceAs;
                break;
            case BgpConst.BGP_MVPN_ROUTE_TYPE.S_PMSI_AD:
                route.sourceIp = config.sourceIp;
                route.groupIp = currentGroupIp;
                route.originatingRouterIp = config.originatingRouterIp;
                break;
            case BgpConst.BGP_MVPN_ROUTE_TYPE.LEAF_AD:
                if (config.leafRouteKey) {
                    route.leafRouteKey = config.leafRouteKey;
                    route.rd = null;
                }
                route.originatingRouterIp = config.originatingRouterIp;
                break;
            case BgpConst.BGP_MVPN_ROUTE_TYPE.SOURCE_ACTIVE_AD:
                route.sourceIp = config.sourceIp;
                route.groupIp = currentGroupIp;
                break;
            case BgpConst.BGP_MVPN_ROUTE_TYPE.SHARED_TREE_JOIN:
            case BgpConst.BGP_MVPN_ROUTE_TYPE.SOURCE_TREE_JOIN:
                route.sourceAs = config.sourceAs;
                route.sourceIp = config.sourceIp;
                route.groupIp = currentGroupIp;
                break;
        }

        callback(route);
    };

    const baseIp = getMvpnBaseIp(config);
    if (baseIp) {
        const isV6Address = ipv6 && ipaddr.parse(baseIp).kind() === 'ipv6';
        const ipType = isV6Address ? BgpConst.IP_TYPE.IPV6 : BgpConst.IP_TYPE.IPV4;
        const bits = isV6Address ? 128 : 32;
        const count = Number(config.count ?? 1);
        if (ipv6 && (!Number.isSafeInteger(count) || count < 1)) throw new Error('MVPN路由数量必须为正整数');
        if (ipv6 && ipToBigInt(baseIp, ipType) + BigInt(count - 1) >= 1n << BigInt(bits))
            throw new Error('MVPN地址递增超出地址范围');
        return forEachGeneratedRouteIp(ipType, baseIp, bits, ipv6 ? count : config.count, emit);
    }

    emit({ ip: '' });
    return 1;
}

function normalizeMvpnTreeInput(input, addressFamily) {
    const ipv6 = Number(addressFamily) === BgpConst.BGP_ADDR_FAMILY.IPV6_MVPN;
    const routeType = Number(input.routeType);
    if (!Number.isInteger(routeType) || routeType < 1 || routeType > 7) throw new Error('MVPN路由类型范围为1~7');
    const route = { routeType, rd: input.rd };
    const ipFields =
        {
            1: ['originatingRouterIp'],
            3: ['sourceIp', 'groupIp', 'originatingRouterIp'],
            4: ['originatingRouterIp'],
            5: ['sourceIp', 'groupIp'],
            6: ['sourceIp', 'groupIp'],
            7: ['sourceIp', 'groupIp']
        }[routeType] || [];
    for (const field of ipFields) {
        const providerAddress = ipv6 && field === 'originatingRouterIp';
        const expected = providerAddress ? 'IPv4或IPv6' : ipv6 ? 'IPv6' : 'IPv4';
        const value = String(input[field] ?? '');
        const address = ipaddr.isValid(value) ? ipaddr.parse(value) : null;
        if (!address || (!providerAddress && address.kind() !== (ipv6 ? 'ipv6' : 'ipv4')))
            throw new Error(`MVPN ${field}必须是${expected}地址`);
        route[field] = address.toString();
    }
    if ([2, 6, 7].includes(routeType)) {
        const sourceAs = Number(input.sourceAs);
        if (input.sourceAs === undefined || !Number.isInteger(sourceAs) || sourceAs < 0 || sourceAs > 0xffffffff)
            throw new Error('MVPN Source AS范围为0~4294967295');
        route.sourceAs = sourceAs;
    }
    if (routeType === 4) {
        const leafRouteKey = String(input.leafRouteKey ?? '')
            .replace(/\s/g, '')
            .toLowerCase();
        if (
            !/^(?:[0-9a-f]{2})+$/.test(leafRouteKey) ||
            leafRouteKey.length / 2 + ipaddr.parse(route.originatingRouterIp).toByteArray().length > 255
        )
            throw new Error('Leaf Route Key必须为非空十六进制，含Origin地址后不能超过255字节');
        route.leafRouteKey = leafRouteKey;
        delete route.rd;
    }
    return route;
}

function isUnreachabilityFamily(family) {
    return (
        family === BgpConst.BGP_ADDR_FAMILY.IPV4_UNREACHABILITY ||
        family === BgpConst.BGP_ADDR_FAMILY.IPV6_UNREACHABILITY
    );
}

function* iterateUnreachabilityRoutes(config, sequence) {
    const resolveReporters = (inputs = [{ reason: 9 }]) => normalizeReporters(inputs, { local: config });
    if (Array.isArray(config.routes)) {
        assertNoAddPath(config);
        for (const input of config.routes) {
            const { ip, mask } = buildNlriSequence({ ...input, addressFamily: config.addressFamily, count: 1 }).at(0);
            yield {
                ip,
                mask,
                reporters: resolveReporters(input.reporters === undefined ? config.reporters : input.reporters)
            };
        }
        return;
    }
    const nlri = sequence ?? buildNlriSequence(config);
    const reporters = resolveReporters(config.reporters);
    for (let index = 0; index < nlri.count; index++) {
        const { ip, mask } = nlri.at(index);
        yield { ip, mask, reporters };
    }
}

function* iterateTreeRouteInputs(config, sequence) {
    const family = Number(config.addressFamily);
    const { VPNV4, VPNV6, L2VPN_EVPN, IPV4_MVPN, IPV6_MVPN, IPV4_QP, IPV6_QP } = BgpConst.BGP_ADDR_FAMILY;
    const { LINK_STATE, LINK_STATE_VPN } = BgpConst.BGP_ADDR_FAMILY;
    if (isUnreachabilityFamily(family)) {
        yield* iterateUnreachabilityRoutes(config, sequence);
        return;
    }
    if (family === LINK_STATE || family === LINK_STATE_VPN) {
        yield* iterateBgpLsRouteInputs({ ...config, vpn: family === LINK_STATE_VPN });
        return;
    }
    const vpn = family === VPNV4 || family === VPNV6;
    const qp = family === IPV4_QP || family === IPV6_QP;
    const mvpn = family === IPV4_MVPN || family === IPV6_MVPN;
    if (qp) validateQpIpGenerationMode(config);
    if (Array.isArray(config.routes)) {
        if (MULTICAST_FAMILIES.includes(family)) {
            for (const input of config.routes)
                yield buildNlriSequence({ ...input, addressFamily: family, count: 1 }).at(0);
            return;
        }
        if (vpn) yield* iterateVpnRouteInputs(config);
        else if (family === L2VPN_EVPN) yield* iterateEvpnRouteInputs(config);
        else if (mvpn) {
            for (const input of config.routes) yield normalizeMvpnTreeInput(input, family);
        } else yield* config.routes;
        return;
    }
    if ((vpn || family === L2VPN_EVPN) && Number(config.pathId ?? 0) !== 0)
        throw new Error('VPN/EVPN地址族尚不支持ADD-PATH，Path ID必须为0');
    const nlri = sequence ?? buildNlriSequence(config);
    for (let index = 0; index < nlri.count; index++) {
        const row = nlri.at(index);
        if (vpn) yield normalizeVpnRoute(row, family === VPNV4 ? 1 : 2);
        else if (family === L2VPN_EVPN) {
            const input = { ...config, ...row };
            if (isEvpnPerEs(input)) Object.assign(input, { label: 0, vni: 0 });
            yield normalizeEvpnRoute(input);
        } else if (mvpn) yield normalizeMvpnTreeInput({ ...config, ...row }, family);
        else if (qp) yield { ...row, dqpn: row.dqpn ?? null };
        else yield row;
    }
}

function withMpRouteDefaults(config) {
    const hop = config.mpNextHop || config.nextHop;
    const origin = isUnreachabilityFamily(Number(config.addressFamily))
        ? BgpConst.BGP_ORIGIN_TYPE.INCOMPLETE
        : BgpConst.BGP_ORIGIN_TYPE.IGP;
    return {
        ...config,
        count: config.count ?? 1,
        attributeRules: config.attributeRules ?? [
            { type: 'origin', value: config.origin ?? origin },
            { type: 'asPath', value: config.asPath ?? '' }
        ],
        nlriRules: config.nlriRules ?? [{ type: 'mpNextHop', mode: hop ? 'fixed' : 'auto', value: hop }]
    };
}

function collectBgpGeneratedRoutes(config, options = {}) {
    const routes = [];
    const addressFamily = config.addressFamily;
    if (isUnreachabilityFamily(Number(addressFamily))) config = withMpRouteDefaults(config);

    const srPolicy = [BgpConst.BGP_ADDR_FAMILY.IPV4_SR_POLICY, BgpConst.BGP_ADDR_FAMILY.IPV6_SR_POLICY].includes(
        addressFamily
    );

    if (config.attributeRules !== undefined || config.nlriRules !== undefined) {
        const count = Array.isArray(config.routes) ? config.routes.length : Number(config.count ?? 1);
        const context = buildAttributeRuleContext(config, options.random || Math.random, count);
        const isQp = [BgpConst.BGP_ADDR_FAMILY.IPV4_QP, BgpConst.BGP_ADDR_FAMILY.IPV6_QP].includes(addressFamily);
        const evpn = addressFamily === BgpConst.BGP_ADDR_FAMILY.L2VPN_EVPN;
        let index = 0;
        const inputs = srPolicy ? iterateSrPolicyRoutes(config) : iterateTreeRouteInputs(config);
        for (const input of inputs) {
            const { attr, mpNextHop, label, rd, pathId, dqpn, ...otherNlri } = getGeneratedAttributeValues(
                context,
                index++
            );
            let row = input;
            if (evpn) row = applyGeneratedEvpnNlri(input, { rd, label, attr, ...otherNlri });
            if (srPolicy) {
                const { distinguisher, color, endpoint, ...path } = input;
                row = { distinguisher, color, endpoint };
                attr.srPolicy = path;
                attr.pathAttributes.push({ type: 'srPolicy', value: path });
            }
            routes.push({
                ...row,
                ...attr.srPolicy,
                addressFamily,
                ...(rd !== undefined ? { rd } : {}),
                ...(!evpn && label !== undefined ? { label } : {}),
                ...(pathId !== undefined ? { pathId } : {}),
                ...(isQp ? { dqpn: dqpn ?? null, nextHop: mpNextHop } : {}),
                mpNextHop,
                ...attr,
                attributePolicy: 'configured',
                configuredAttributes: attr.pathAttributes.map(entry => entry.type)
            });
        }
        return routes;
    }

    if (MULTICAST_FAMILIES.includes(addressFamily))
        return Array.from(iterateTreeRouteInputs(config), route => ({ addressFamily, ...route }));
    if (srPolicy) return Array.from(iterateSrPolicyRoutes(config), route => ({ addressFamily, ...route }));
    if ([BgpConst.BGP_ADDR_FAMILY.LINK_STATE, BgpConst.BGP_ADDR_FAMILY.LINK_STATE_VPN].includes(addressFamily))
        return Array.from(iterateTreeRouteInputs(config), route => ({ addressFamily, ...route }));

    if (addressFamily === BgpConst.BGP_ADDR_FAMILY.VPNV4 || addressFamily === BgpConst.BGP_ADDR_FAMILY.VPNV6) {
        const count = Array.isArray(config.routes) ? config.routes.length : Number(config.count ?? 1);
        const context = buildAttributeRuleContext(config, options.random || Math.random, count);
        forEachVpnGeneratedRoute(config, (route, index) => {
            const generated = getGeneratedAttributeValues(context, index);
            routes.push({
                addressFamily,
                ...route,
                ...(generated.rd !== undefined ? { rd: generated.rd } : {}),
                ...(generated.label !== undefined ? { label: generated.label } : {}),
                customAttr: config.customAttr || null,
                rt: config.rt || null
            });
        });
        return routes;
    }

    if (addressFamily === BgpConst.BGP_ADDR_FAMILY.L2VPN_EVPN) {
        const count = Array.isArray(config.routes) ? config.routes.length : Number(config.count ?? 1);
        const context = buildAttributeRuleContext(config, options.random || Math.random, count);
        forEachEvpnGeneratedRoute(config, (route, index) => {
            const generated = getGeneratedAttributeValues(context, index);
            routes.push({
                addressFamily,
                ...applyGeneratedEvpnNlri(route, generated),
                ...(generated.attr.srv6Services ? { srv6Services: generated.attr.srv6Services } : {}),
                customAttr: config.customAttr || null,
                rt: config.rt || null
            });
        });
        return routes;
    }

    if (addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_UNC || addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV6_UNC) {
        const ipType =
            addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_UNC ? BgpConst.IP_TYPE.IPV4 : BgpConst.IP_TYPE.IPV6;
        const srv6Context = buildSrv6SidGenerationContext(config);
        for (const route of iterateGeneratedUnicastRoutes(config, ipType)) {
            const routeInfo = {
                ...route,
                addressFamily,
                rd: normalizeRouteRd(route.rd ?? config.rd),
                pathId: normalizeOptionalPathId(route.pathId) ?? DEFAULT_GENERATED_PATH_ID,
                customAttr: config.customAttr || null,
                rt: config.rt || null
            };
            applyLegacySrv6Attributes(routeInfo, route, srv6Context, routes.length);
            routes.push(routeInfo);
        }
        return routes;
    }

    if (addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST) {
        const labelContext = buildLabelGenerationContext(config);
        const srv6Context = buildSrv6SidGenerationContext(config);
        forEachGeneratedRouteIp(BgpConst.IP_TYPE.IPV4, config.prefix, config.mask, config.count, (route, index) => {
            const routeInfo = {
                addressFamily,
                ip: route.ip,
                mask: route.mask,
                label: getGeneratedLabel(labelContext, index),
                customAttr: config.customAttr || null,
                rt: config.rt || null
            };
            applyLegacySrv6Attributes(routeInfo, route, srv6Context, index);
            routes.push(routeInfo);
        });
        return routes;
    }

    if ([BgpConst.BGP_ADDR_FAMILY.IPV4_MVPN, BgpConst.BGP_ADDR_FAMILY.IPV6_MVPN].includes(addressFamily)) {
        forEachMvpnGeneratedRoute(config, route => routes.push(route));
        return routes;
    }

    if (addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_QP || addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV6_QP) {
        const ipType =
            addressFamily === BgpConst.BGP_ADDR_FAMILY.IPV4_QP ? BgpConst.IP_TYPE.IPV4 : BgpConst.IP_TYPE.IPV6;
        validateQpIpGenerationMode(config);
        if (Array.isArray(config.routes)) return config.routes.map(route => ({ addressFamily, ...route }));
        if (config.ipGenerationMode === 'rangeIncrement') throw new Error('指定范围递增QP路由请使用树属性和NLRI规则');
        forEachQpGeneratedRoute(
            config,
            ipType,
            route => {
                routes.push({
                    addressFamily,
                    ip: route.ip,
                    mask: route.mask,
                    dqpn: route.dqpn,
                    nextHop: route.bsid,
                    customAttr: config.customAttr || null
                });
            },
            options
        );
        return routes;
    }

    return routes;
}

module.exports = {
    collectBgpGeneratedRoutes,
    isUnreachabilityFamily,
    withMpRouteDefaults,
    iterateTreeRouteInputs,
    isAddPathGenerationEnabled,
    getAddPathGenerationCount,
    iterateGeneratedUnicastRoutes,
    getGeneratedUnicastPathIds,
    buildRandomAsPathGenerationContext,
    getGeneratedRandomAsPath,
    forEachMvpnGeneratedRoute,
    forEachVpnGeneratedRoute,
    forEachEvpnGeneratedRoute,
    forEachQpGeneratedRoute,
    buildLabelGenerationContext,
    getGeneratedLabel,
    buildSrv6SidGenerationContext,
    applyLegacySrv6Attributes,
    getGeneratedSrv6Sid
};
