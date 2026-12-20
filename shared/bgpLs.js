const ipaddr = require('ipaddr.js');
const lsPrefix = require('./bgpLsPrefix.js');
const lsPolicy = require('./bgpLsPolicy.js');
const fields = require('./bgpLsFields.js');
const behaviorNames = require('./bgpSrv6EndpointBehaviors.json');
const linkState = require('./bgpLinkState.json');
const { NLRI, PROTOCOL, MSD } = linkState;
const SRV6_MSD = new Set([MSD.SRH_MAX_SEGMENTS_LEFT, MSD.SRH_MAX_END_POP, MSD.SRH_MAX_H_ENCAPS, MSD.SRH_MAX_END_D]);
const OCTET_BITS = 8;
const OCTET_MASK = 0xffn;
const ISIS_SYSTEM_ID_BITS = 48;
const LINK_STEP = 2n;
const LINK_ID_BITS = 32;
const LINK_LOCAL_V4 = { start: 0xa9fe0000n, end: 0xa9ff0000n };
const LINK_LOCAL_V6 = { start: 0xfe80n << 112n, end: 0xfec0n << 112n };
const IPV6_MULTICAST_START = 0xffn << 120n;
const MAX_ISIS_METRIC = 0xffffff;
const MAX_MT_ID = 0x0fff;
const RESERVED_PEER_FLAGS = 0x1f;
const SID_STRUCTURE_PARTS = 4;
const END = 1;
const END_X = 5;
const OSPF_EXTERNAL_TYPES = [3, 4];
const { UINT8, UINT16, IPV4_BITS, IPV6_BITS, UINT32, present, invalid, integer, address, getBase } = fields;
const isEndXBehavior = value => /^End\.X( |$)/.test(behaviorNames[value]);

function ipField(value, field, bits, step = 1n) {
    const bytes = address(value, field, bits).toByteArray();
    const number = bytes.reduce((n, byte) => (n << BigInt(OCTET_BITS)) + BigInt(byte), 0n);
    return {
        field,
        bits,
        start: (number / step) * step,
        step,
        format: n =>
            ipaddr
                .fromByteArray(bytes.map((_, i) => Number((n >> BigInt(bits - OCTET_BITS * (i + 1))) & OCTET_MASK)))
                .toString()
    };
}

function routerField(value, field, protocolId) {
    if (protocolId > PROTOCOL.ISIS_L2) return ipField(value, field, IPV4_BITS);
    const text = String(value ?? '').trim();
    if (!/^(?:[\da-f]{12}|[\da-f]{4}(?:\.[\da-f]{4}){2}|[\da-f]{2}(?::[\da-f]{2}){5})$/i.test(text))
        invalid(field, 'IS-IS System ID 需要 6 字节十六进制，例如 0000.0000.0001');
    return {
        field,
        bits: ISIS_SYSTEM_ID_BITS,
        start: BigInt('0x' + text.replace(/[.:]/g, '')),
        step: 1n,
        format: n => n.toString(16).padStart(12, '0').match(/..../g).join('.')
    };
}

function linkFields(config, count) {
    if (config.linkMode === 'id' || config.linkMode === undefined) {
        return ['localLinkId', 'remoteLinkId'].map(field => ({
            field,
            bits: LINK_ID_BITS,
            start: BigInt(integer(config[field], field)),
            step: LINK_STEP,
            format: Number
        }));
    }
    if (!['ipv4', 'ipv6'].includes(config.linkMode)) invalid('linkMode', '请选择链路标识类型');
    const bits = config.linkMode === 'ipv4' ? IPV4_BITS : IPV6_BITS;
    // RFC 9552 §5.2.2 prohibits link-local interface/neighbor addresses, including inside a generated range.
    const { start: localStart, end: localEnd } = bits === IPV4_BITS ? LINK_LOCAL_V4 : LINK_LOCAL_V6;
    return ['interfaceAddress', 'neighborAddress'].map(field => {
        const axis = ipField(config[field], field, bits);
        axis.step = LINK_STEP;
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
            const type = integer(parts[0], 'msd', 1, UINT8);
            if (!SRV6_MSD.has(type)) invalid('msd', 'SRv6 MSD 类型应为 41、42、44 或 45');
            if (seen.has(type)) invalid('msd', `MSD 类型 ${type} 重复`);
            seen.add(type);
            return `${type}:${integer(parts[1], 'msd', 0, UINT8)}`;
        })
        .join(',');
}

function normalizeSidStructure(value) {
    const lengths = String(value)
        .split('/')
        .map(part => integer(part, 'sidStructure', 0, IPV6_BITS));
    if (lengths.length !== SID_STRUCTURE_PARTS || lengths.reduce((n, bits) => n + bits, 0) > IPV6_BITS)
        invalid('sidStructure', 'SID Structure 需要四段位长，例如 32/16/16/0，总长度不超过 128');
    return lengths.join('/');
}

function srv6Attributes(config, { routeType, protocolId }) {
    const attrs = {};
    if (protocolId === PROTOCOL.OSPF_V2) return attrs;
    const value = (name, max = UINT8, fallback = 0) =>
        integer(present(config[name]) ? config[name] : fallback, name, 0, max);
    if ((routeType === NLRI.NODE || routeType === NLRI.LINK) && present(config.msd))
        attrs.msd = normalizeMsd(config.msd);
    if (routeType === NLRI.NODE && present(config.capabilityFlags))
        attrs.capabilityFlags = value('capabilityFlags', UINT16);
    if (routeType === NLRI.IPV6_PREFIX && present(config.locatorMetric)) {
        attrs.locatorMetric = value('locatorMetric', UINT32);
        attrs.locatorFlags = value('locatorFlags');
        attrs.algorithm = value('algorithm');
    }
    if (routeType === NLRI.SRV6_SID || (routeType === NLRI.LINK && present(config.endXSid))) {
        attrs.algorithm = value('algorithm');
        attrs.sidFlags = value('sidFlags');
        if (present(config.sidStructure)) attrs.sidStructure = normalizeSidStructure(config.sidStructure);
        if (routeType === NLRI.LINK) {
            attrs.endXMode = config.endXMode ?? 'p2p';
            if (!['p2p', 'lan'].includes(attrs.endXMode)) invalid('endXMode', '请选择 End.X 链路类型');
            if (
                attrs.endXMode === 'lan' &&
                ![PROTOCOL.ISIS_L1, PROTOCOL.ISIS_L2, PROTOCOL.OSPF_V3].includes(protocolId)
            )
                invalid('endXMode', 'LAN End.X 仅适用于 IS-IS 和 OSPFv3');
            attrs.endXBehavior = value('endXBehavior', UINT16, END_X);
            if (!isEndXBehavior(attrs.endXBehavior)) invalid('endXBehavior', 'End.X SID 需要 End.X 端点行为');
            attrs.weight = value('weight');
        } else {
            attrs.endpointBehavior = value('endpointBehavior', UINT16, protocolId === PROTOCOL.BGP ? END_X : END);
            if ([PROTOCOL.DIRECT, PROTOCOL.BGP].includes(protocolId) && attrs.sidFlags)
                invalid('sidFlags', 'Direct 和 BGP EPE 的 Endpoint Behavior Flags 必须为 0');
            if (protocolId === PROTOCOL.BGP) {
                if (!isEndXBehavior(attrs.endpointBehavior)) invalid('endpointBehavior', 'BGP EPE 需要 End.X 端点行为');
                attrs.peerAs = integer(config.peerAs, 'peerAs', 1);
                attrs.peerBgpId = address(config.peerBgpId, 'peerBgpId', IPV4_BITS).toString();
                if (attrs.peerBgpId === '0.0.0.0') invalid('peerBgpId', 'Peer BGP ID 不能为 0');
                attrs.peerFlags = value('peerFlags');
                if (attrs.peerFlags & RESERVED_PEER_FLAGS)
                    invalid('peerFlags', 'Peer Flags 仅允许 B、S、P 位（128、64、32）');
                attrs.weight = value('weight');
            }
        }
    }
    return attrs;
}

// Compile the same monotone ranges for the editor, overlap checks and the worker.
// Only NLRI fields participate in identity. The End.X SID counter is a path attribute.
function validateBgpLsConfig(config) {
    if (Number(config.routeType) === NLRI.SR_POLICY) return lsPolicy.validatePolicy(config);
    const { count, fixed } = getBase(config);
    const { routeType } = fixed;
    const protocolId = integer(
        config.protocolId,
        'protocolId',
        PROTOCOL.ISIS_L1,
        routeType === NLRI.SRV6_SID ? PROTOCOL.BGP : PROTOCOL.OSPF_V3
    );
    if (routeType === NLRI.SRV6_SID && protocolId === PROTOCOL.OSPF_V2) invalid('protocolId', 'SRv6 SID 不支持 OSPFv2');
    fixed.protocolId = protocolId;
    const ospf = protocolId === PROTOCOL.OSPF_V2 || protocolId === PROTOCOL.OSPF_V3;
    const isPrefix = routeType === NLRI.IPV4_PREFIX || routeType === NLRI.IPV6_PREFIX;
    if (protocolId === PROTOCOL.BGP) fixed.asn = integer(config.asn, 'asn', 1);
    else {
        if (present(config.asn)) fixed.asn = integer(config.asn, 'asn');
        if (present(config.bgpLsId)) fixed.bgpLsId = integer(config.bgpLsId, 'bgpLsId');
    }
    if (ospf && isPrefix) fixed.ospfRouteType = integer(config.ospfRouteType ?? 1, 'ospfRouteType', 1, 6);
    if (ospf && !OSPF_EXTERNAL_TYPES.includes(fixed.ospfRouteType))
        fixed.areaId = address(config.areaId ?? '0.0.0.0', 'areaId', IPV4_BITS).toString();

    const router = routerField(config.routerId, 'routerId', protocolId);
    if (protocolId === PROTOCOL.BGP && router.start === 0n) invalid('routerId', 'BGP Router ID 不能为 0');
    if (routeType !== NLRI.NODE) fixed.routerId = router.format(router.start);
    const attributes = srv6Attributes(config, fixed);
    let axes;
    if (routeType === NLRI.NODE) {
        axes = [router];
        if (present(config.nodeName)) {
            if (typeof config.nodeName !== 'string' || !/^[\x20-\x7e]{1,255}$/.test(config.nodeName))
                invalid('nodeName', 'Node Name 需要 1–255 个可打印 ASCII 字符');
            attributes.nodeName = String(config.nodeName);
        }
    } else if (routeType === NLRI.LINK) {
        const remote = routerField(config.remoteRouterId, 'remoteRouterId', protocolId);
        fixed.remoteRouterId = remote.format(remote.start);
        fixed.linkMode = config.linkMode ?? 'id';
        axes = linkFields(config, BigInt(count));
        if (present(config.igpMetric))
            attributes.igpMetric = integer(config.igpMetric, 'igpMetric', 0, ospf ? UINT16 : MAX_ISIS_METRIC);
    } else if (routeType === NLRI.SRV6_SID) {
        if (present(config.mtId)) fixed.mtId = integer(config.mtId, 'mtId', 0, MAX_MT_ID);
        axes = [ipField(config.lsSid, 'lsSid', IPV6_BITS)];
    } else {
        const bits = routeType === NLRI.IPV4_PREFIX ? IPV4_BITS : IPV6_BITS;
        fixed.mask = integer(config.mask, 'mask', 0, bits);
        const prefix = ipField(config.ip ?? config.prefix, 'prefix', bits, 1n << BigInt(bits - fixed.mask));
        axes = [{ ...prefix, field: 'ip' }];
        if (present(config.prefixMetric)) attributes.prefixMetric = integer(config.prefixMetric, 'prefixMetric');
    }
    const counters = attributes.endXMode ? [...axes, ipField(config.endXSid, 'endXSid', IPV6_BITS)] : axes;
    for (const axis of counters) {
        const end = axis.start + axis.step * BigInt(count - 1);
        if (end >= 1n << BigInt(axis.bits)) invalid('count', `${axis.field} 递增超出范围`);
        if (axis.field === 'lsSid' || axis.field === 'endXSid') {
            if (!axis.start || axis.start >= IPV6_MULTICAST_START)
                invalid(axis.field, 'SRv6 SID 需要非零的 IPv6 单播地址');
            if (end >= IPV6_MULTICAST_START) invalid('count', 'SRv6 SID 递增进入 IPv6 组播地址范围');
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
