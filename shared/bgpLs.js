const ipaddr = require('ipaddr.js');
const lsPrefix = require('./bgpLsPrefix.js');
const lsPolicy = require('./bgpLsPolicy.js');
const fields = require('./bgpLsFields.js');
const behaviorNames = require('./bgpSrv6EndpointBehaviors.json');
const { UINT32, present, invalid, integer, address, getBase } = fields;
const isEndXBehavior = value => /^End\.X( |$)/.test(behaviorNames[value]);

function ipField(value, field, bits, step = 1n) {
    const bytes = address(value, field, bits).toByteArray();
    const number = bytes.reduce((n, byte) => (n << 8n) + BigInt(byte), 0n);
    return {
        field,
        bits,
        start: (number / step) * step,
        step,
        format: n =>
            ipaddr.fromByteArray(bytes.map((_, i) => Number((n >> BigInt(bits - 8 * i - 8)) & 255n))).toString()
    };
}

function routerField(value, field, protocolId) {
    if (protocolId > 2) return ipField(value, field, 32);
    const text = String(value ?? '').trim();
    if (!/^(?:[\da-f]{12}|[\da-f]{4}(?:\.[\da-f]{4}){2}|[\da-f]{2}(?::[\da-f]{2}){5})$/i.test(text))
        invalid(field, 'IS-IS System ID 需要 6 字节十六进制，例如 0000.0000.0001');
    return {
        field,
        bits: 48,
        start: BigInt('0x' + text.replace(/[.:]/g, '')),
        step: 1n,
        format: n => n.toString(16).padStart(12, '0').match(/..../g).join('.')
    };
}

function linkFields(config, count) {
    if (config.linkMode === 'id' || config.linkMode === undefined) {
        return ['localLinkId', 'remoteLinkId'].map(field => ({
            field,
            bits: 32,
            start: BigInt(integer(config[field], field)),
            step: 2n,
            format: Number
        }));
    }
    if (!['ipv4', 'ipv6'].includes(config.linkMode)) invalid('linkMode', '请选择链路标识类型');
    const bits = config.linkMode === 'ipv4' ? 32 : 128;
    // RFC 9552 §5.2.2 prohibits link-local interface/neighbor addresses, including inside a generated range.
    const localStart = bits === 32 ? 0xa9fe0000n : 0xfe80n << 112n;
    const localEnd = bits === 32 ? 0xa9ff0000n : 0xfec0n << 112n;
    return ['interfaceAddress', 'neighborAddress'].map(field => {
        const axis = ipField(config[field], field, bits);
        axis.step = 2n;
        if (axis.start < localEnd && axis.start + axis.step * (count - 1n) >= localStart)
            invalid(field, '链路地址范围不能包含链路本地地址，请改用 Local/Remote ID');
        return axis;
    });
}

function normalizeMsd(value) {
    const seen = new Set();
    return String(value)
        .split(',')
        .map(pair => {
            const parts = pair.split(':');
            if (parts.length !== 2) invalid('msd', 'MSD 使用类型:深度格式，多项用逗号分隔');
            const type = integer(parts[0], 'msd', 1, 255);
            if (![41, 42, 44, 45].includes(type)) invalid('msd', 'SRv6 MSD 类型应为 41、42、44 或 45');
            if (seen.has(type)) invalid('msd', `MSD 类型 ${type} 重复`);
            seen.add(type);
            return `${type}:${integer(parts[1], 'msd', 0, 255)}`;
        })
        .join(',');
}

function normalizeSidStructure(value) {
    const lengths = String(value)
        .split('/')
        .map(part => integer(part, 'sidStructure', 0, 128));
    if (lengths.length !== 4 || lengths.reduce((n, bits) => n + bits, 0) > 128)
        invalid('sidStructure', 'SID Structure 需要四段位长，例如 32/16/16/0，总长度不超过 128');
    return lengths.join('/');
}

function srv6Attributes(config, { routeType, protocolId }) {
    const attrs = {};
    if (protocolId === 3) return attrs;
    const value = (name, max = 255, fallback = 0) =>
        integer(present(config[name]) ? config[name] : fallback, name, 0, max);
    if ((routeType === 1 || routeType === 2) && present(config.msd)) attrs.msd = normalizeMsd(config.msd);
    if (routeType === 1 && present(config.capabilityFlags)) attrs.capabilityFlags = value('capabilityFlags', 0xffff);
    if (routeType === 4 && present(config.locatorMetric)) {
        attrs.locatorMetric = value('locatorMetric', UINT32);
        attrs.locatorFlags = value('locatorFlags');
        attrs.algorithm = value('algorithm');
    }
    if (routeType === 6 || (routeType === 2 && present(config.endXSid))) {
        attrs.algorithm = value('algorithm');
        attrs.sidFlags = value('sidFlags');
        if (present(config.sidStructure)) attrs.sidStructure = normalizeSidStructure(config.sidStructure);
        if (routeType === 2) {
            attrs.endXMode = config.endXMode ?? 'p2p';
            if (!['p2p', 'lan'].includes(attrs.endXMode)) invalid('endXMode', '请选择 End.X 链路类型');
            if (attrs.endXMode === 'lan' && ![1, 2, 6].includes(protocolId))
                invalid('endXMode', 'LAN End.X 仅适用于 IS-IS 和 OSPFv3');
            attrs.endXBehavior = value('endXBehavior', 0xffff, 5);
            if (!isEndXBehavior(attrs.endXBehavior)) invalid('endXBehavior', 'End.X SID 需要 End.X 端点行为');
            attrs.weight = value('weight');
        } else {
            attrs.endpointBehavior = value('endpointBehavior', 0xffff, protocolId === 7 ? 5 : 1);
            if ([4, 7].includes(protocolId) && attrs.sidFlags)
                invalid('sidFlags', 'Direct 和 BGP EPE 的 Endpoint Behavior Flags 必须为 0');
            if (protocolId === 7) {
                if (!isEndXBehavior(attrs.endpointBehavior)) invalid('endpointBehavior', 'BGP EPE 需要 End.X 端点行为');
                attrs.peerAs = integer(config.peerAs, 'peerAs', 1);
                attrs.peerBgpId = address(config.peerBgpId, 'peerBgpId', 32).toString();
                if (attrs.peerBgpId === '0.0.0.0') invalid('peerBgpId', 'Peer BGP ID 不能为 0');
                attrs.peerFlags = value('peerFlags');
                if (attrs.peerFlags & 0x1f) invalid('peerFlags', 'Peer Flags 仅允许 B、S、P 位（128、64、32）');
                attrs.weight = value('weight');
            }
        }
    }
    return attrs;
}

// Compile the same monotone ranges for the editor, overlap checks and the worker.
// Only NLRI fields participate in identity. The End.X SID counter is a path attribute.
function validateBgpLsConfig(config) {
    if (Number(config.routeType) === 5) return lsPolicy.validatePolicy(config);
    const { count, fixed } = getBase(config);
    const { routeType } = fixed;
    const protocolId = integer(config.protocolId, 'protocolId', 1, routeType === 6 ? 7 : 6);
    if (routeType === 6 && protocolId === 3) invalid('protocolId', 'SRv6 SID 不支持 OSPFv2');
    fixed.protocolId = protocolId;
    const ospf = protocolId === 3 || protocolId === 6;
    const isPrefix = routeType === 3 || routeType === 4;
    if (protocolId === 7) fixed.asn = integer(config.asn, 'asn', 1);
    else {
        if (present(config.asn)) fixed.asn = integer(config.asn, 'asn');
        if (present(config.bgpLsId)) fixed.bgpLsId = integer(config.bgpLsId, 'bgpLsId');
    }
    if (ospf && isPrefix) fixed.ospfRouteType = integer(config.ospfRouteType ?? 1, 'ospfRouteType', 1, 6);
    if (ospf && ![3, 4].includes(fixed.ospfRouteType))
        fixed.areaId = address(config.areaId ?? '0.0.0.0', 'areaId', 32).toString();

    const router = routerField(config.routerId, 'routerId', protocolId);
    if (protocolId === 7 && router.start === 0n) invalid('routerId', 'BGP Router ID 不能为 0');
    if (routeType !== 1) fixed.routerId = router.format(router.start);
    const attributes = srv6Attributes(config, fixed);
    let axes;
    if (routeType === 1) {
        axes = [router];
        if (present(config.nodeName)) {
            if (typeof config.nodeName !== 'string' || !/^[\x20-\x7e]{1,255}$/.test(config.nodeName))
                invalid('nodeName', 'Node Name 需要 1–255 个可打印 ASCII 字符');
            attributes.nodeName = String(config.nodeName);
        }
    } else if (routeType === 2) {
        const remote = routerField(config.remoteRouterId, 'remoteRouterId', protocolId);
        fixed.remoteRouterId = remote.format(remote.start);
        fixed.linkMode = config.linkMode ?? 'id';
        axes = linkFields(config, BigInt(count));
        if (present(config.igpMetric))
            attributes.igpMetric = integer(config.igpMetric, 'igpMetric', 0, ospf ? 0xffff : 0xffffff);
    } else if (routeType === 6) {
        if (present(config.mtId)) fixed.mtId = integer(config.mtId, 'mtId', 0, 4095);
        axes = [ipField(config.lsSid, 'lsSid', 128)];
    } else {
        const bits = routeType === 3 ? 32 : 128;
        fixed.mask = integer(config.mask, 'mask', 0, bits);
        const prefix = ipField(config.ip ?? config.prefix, 'prefix', bits, 1n << BigInt(bits - fixed.mask));
        axes = [{ ...prefix, field: 'ip' }];
        if (present(config.prefixMetric)) attributes.prefixMetric = integer(config.prefixMetric, 'prefixMetric');
    }
    const counters = attributes.endXMode ? [...axes, ipField(config.endXSid, 'endXSid', 128)] : axes;
    for (const axis of counters) {
        const end = axis.start + axis.step * BigInt(count - 1);
        if (end >= 1n << BigInt(axis.bits)) invalid('count', `${axis.field} 递增超出范围`);
        if (axis.field === 'lsSid' || axis.field === 'endXSid') {
            const multicast = 0xffn << 120n;
            if (!axis.start || axis.start >= multicast) invalid(axis.field, 'SRv6 SID 需要非零的 IPv6 单播地址');
            if (end >= multicast) invalid('count', 'SRv6 SID 递增进入 IPv6 组播地址范围');
        }
    }
    const at = index => {
        if (!Number.isSafeInteger(index) || index < 0 || index >= count) invalid('count', 'BGP-LS 路由序号超出范围');
        const route = { ...fixed, ...attributes };
        for (const axis of counters) route[axis.field] = axis.format(axis.start + axis.step * BigInt(index));
        return route;
    };
    const format = values => {
        const span = axes.map((axis, i) => axis.format(values[i])).join('→');
        return `${lsPrefix.routeTypes[routeType]} · ${span}${isPrefix ? '/' + fixed.mask : ''}`;
    };
    const range = {
        signature: JSON.stringify(fixed),
        start: axes.map(axis => axis.start),
        step: axes.map(axis => axis.step),
        count: BigInt(count),
        format
    };
    return { count, at, range };
}

const normalizeBgpLsRoute = config => validateBgpLsConfig({ ...config, count: 1 }).at(0);
const getBgpLsRouteAt = (config, index) => validateBgpLsConfig(config).at(index);
const getBgpLsRange = config => validateBgpLsConfig(config).range;

module.exports = { validateBgpLsConfig, getBgpLsRouteAt, getBgpLsRange, normalizeBgpLsRoute, isEndXBehavior };
