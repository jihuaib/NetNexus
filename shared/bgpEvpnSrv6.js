const conditions = require('./bgpAttributeConditions.js');

const routeTypes = require('./bgpRouteTypes.json');
const { EVPN } = routeTypes;
const BEHAVIOR = { DX6: 16, DX4: 17, DT6: 18, DT4: 19, DT46: 20, DX2: 21, DX2V: 22, DT2U: 23, DT2M: 24 };
const IPV6_BITS = 128;
const IPV6_GROUPS = 8;
const GROUP_BITS = BigInt(IPV6_BITS / IPV6_GROUPS);
const PER_ES_TAG = 0xffffffff;
const IPV4_OCTETS = 4;
const MAX_OCTET = 255;
const OCTET_BITS = 8;

const STRUCTURE_FIELDS = [
    'locatorBlockLength',
    'locatorNodeLength',
    'functionLength',
    'argumentLength',
    'transpositionLength',
    'transpositionOffset'
];
const DEFAULT_STRUCTURE = {
    locatorBlockLength: 32,
    locatorNodeLength: 32,
    functionLength: 64,
    argumentLength: 0,
    transpositionLength: 0,
    transpositionOffset: 0
};

function isEvpnPerEs(config) {
    return (
        Number(config.routeType) === EVPN.AUTO_DISCOVERY &&
        Number(config.ethernetTagId ?? config.ethernetTag) === PER_ES_TAG
    );
}

function isEvpnPerEsTemplate(config) {
    return isEvpnPerEs(config.nlriPatterns ? conditions.conditionModel(config) : config);
}

function normalizeEvpnSrv6Parameters(rule, config) {
    if (config.nlriPatterns) config = conditions.conditionModel(config);
    const routeType = Number(config.routeType);
    const serviceType = rule.type === 'srv6L2' ? 'l2' : rule.type === 'srv6L3' ? 'l3' : '';
    if (!serviceType || config.encapsulationType !== 'srv6') throw new Error('SRv6 Service SID仅适用于EVPN SRv6封装');
    let allowed;
    if (serviceType === 'l2') {
        allowed =
            routeType === EVPN.AUTO_DISCOVERY
                ? isEvpnPerEs(config)
                    ? [BEHAVIOR.DT2M]
                    : [BEHAVIOR.DX2, BEHAVIOR.DX2V, BEHAVIOR.DT2U]
                : routeType === EVPN.MAC_IP
                  ? [BEHAVIOR.DX2, BEHAVIOR.DT2U]
                  : routeType === EVPN.INCLUSIVE_MULTICAST
                    ? [BEHAVIOR.DT2M]
                    : [];
    } else {
        const payloadIp = String(
            routeType === EVPN.MAC_IP
                ? (config.ipAddress ?? config.ip ?? '')
                : (config.prefix ?? config.ip ?? config.ipPrefix ?? '')
        ).trim();
        allowed =
            [EVPN.MAC_IP, EVPN.IP_PREFIX].includes(routeType) && payloadIp
                ? payloadIp.includes(':')
                    ? [BEHAVIOR.DX6, BEHAVIOR.DT6, BEHAVIOR.DT46]
                    : [BEHAVIOR.DX4, BEHAVIOR.DT4, BEHAVIOR.DT46]
                : [];
    }
    if (!allowed.length) throw new Error(`EVPN Type ${routeType}不支持SRv6 ${serviceType.toUpperCase()} Service SID`);
    const fallback =
        serviceType === 'l3'
            ? BEHAVIOR.DT46
            : isEvpnPerEs(config) || routeType === EVPN.INCLUSIVE_MULTICAST
              ? BEHAVIOR.DT2M
              : BEHAVIOR.DT2U;
    const endpointBehavior = Number(rule.endpointBehavior ?? fallback);
    if (!Number.isInteger(endpointBehavior) || !allowed.includes(endpointBehavior))
        throw new Error(`SRv6 Endpoint Behavior不适用于当前EVPN路由，允许值为 ${allowed.join(', ')}`);
    const srv6SidStructure = Object.fromEntries(
        STRUCTURE_FIELDS.map(key => {
            const value = Number(rule[key] ?? DEFAULT_STRUCTURE[key]);
            if (!Number.isInteger(value) || value < 0 || value > IPV6_BITS)
                throw new Error(`SRv6 SID结构字段 ${key} 范围为0 ~ 128`);
            return [key, value];
        })
    );
    const {
        locatorBlockLength,
        locatorNodeLength,
        functionLength,
        argumentLength,
        transpositionLength,
        transpositionOffset
    } = srv6SidStructure;
    if (locatorBlockLength + locatorNodeLength + functionLength + argumentLength > IPV6_BITS)
        throw new Error('SRv6 SID结构总位数不能超过128');
    if (argumentLength !== 0) throw new Error('EVPN SRv6当前支持完整SID和Local Bias，Argument Length必须为0');
    if (transpositionLength !== 0 || transpositionOffset !== 0)
        throw new Error('EVPN SRv6使用完整SID，转置长度和偏移必须为0');
    return { serviceType, endpointBehavior, srv6SidStructure };
}

function ipv6Number(value) {
    let text = String(value ?? '').trim();
    if (!text.includes(':') || text.includes('%')) throw new Error('SRv6 SID必须是IPv6地址');
    if (text.includes('.')) {
        const split = text.lastIndexOf(':');
        const bytes = text.slice(split + 1).split('.');
        if (bytes.length !== IPV4_OCTETS || bytes.some(byte => !/^\d+$/.test(byte) || Number(byte) > MAX_OCTET))
            throw new Error('SRv6 SID必须是IPv6地址');
        text =
            text.slice(0, split + 1) +
            ((Number(bytes[0]) << OCTET_BITS) | Number(bytes[1])).toString(16) +
            ':' +
            ((Number(bytes[2]) << OCTET_BITS) | Number(bytes[3])).toString(16);
    }
    const halves = text.split('::');
    if (halves.length > 2) throw new Error('SRv6 SID必须是IPv6地址');
    const left = halves[0] ? halves[0].split(':') : [];
    const right = halves.length === 2 && halves[1] ? halves[1].split(':') : [];
    const missing = IPV6_GROUPS - left.length - right.length;
    if ((halves.length === 1 && missing !== 0) || (halves.length === 2 && missing < 1))
        throw new Error('SRv6 SID必须是IPv6地址');
    const groups = [...left, ...Array(halves.length === 2 ? missing : 0).fill('0'), ...right];
    if (groups.some(group => !/^[\da-f]{1,4}$/i.test(group))) throw new Error('SRv6 SID必须是IPv6地址');
    return groups.reduce((number, group) => (number << GROUP_BITS) + BigInt(`0x${group}`), 0n);
}

function validateEvpnSrv6Sid(value, parameters, config) {
    const sid = ipv6Number(value);
    if (isEvpnPerEsTemplate(config) && sid !== 0n) throw new Error('EVPN Type 1 per-ES Local Bias的SRv6 SID必须为::');
    const structure = parameters.srv6SidStructure;
    const used = structure.locatorBlockLength + structure.locatorNodeLength + structure.functionLength;
    const tailMask = (1n << BigInt(IPV6_BITS - used)) - 1n;
    if ((sid & tailMask) !== 0n) throw new Error('SRv6 SID在Locator和Function之后的位必须为0');
    return true;
}

module.exports = { BEHAVIOR, isEvpnPerEs, isEvpnPerEsTemplate, normalizeEvpnSrv6Parameters, validateEvpnSrv6Sid };
