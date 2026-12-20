const fields = require('./bgpLsFields.js');
const srPolicy = require('./bgpSrPolicy.js');

const linkState = require('./bgpLinkState.json');
const { NLRI, PROTOCOL } = linkState;
const ORIGIN = { PCEP: 1, BGP: 2, CONFIGURED: 3 };
const DEFAULT_PREFERENCE = 100;
const MAX_UPDATE_BYTES = 4096;
const MPLS_SEGMENT_BYTES = 13;
const SRV6_SEGMENT_BYTES = 25;
const { IPV4_BITS, IPV6_BITS, address, integer, invalid, present, getBase, UINT32 } = fields;

function policyAddress(value, field, bits = String(value).includes(':') ? IPV6_BITS : IPV4_BITS, allowZero = false) {
    const ip = address(value, field, bits);
    if (['multicast', 'broadcast'].includes(ip.range()) || (!allowZero && ip.range() === 'unspecified'))
        invalid(field, field + ' 需要有效的单播地址');
    return ip.toString();
}

function policyState(config) {
    const state = { preference: integer(config.preference ?? DEFAULT_PREFERENCE, 'preference'), segments: [] };
    for (const key of ['candidateName', 'policyName']) {
        if (!present(config[key])) continue;
        if (typeof config[key] !== 'string' || !/^[\x20-\x7e]{1,255}$/.test(config[key]))
            invalid(key, key + ' 需要 1–255 个可打印 ASCII 字符');
        state[key] = config[key];
    }
    if (present(config.bindingSid)) state.bindingSid = policyAddress(config.bindingSid, 'bindingSid', IPV6_BITS);
    if (present(config.segments) && !(Array.isArray(config.segments) && !config.segments.length)) {
        const segments = Array.isArray(config.segments) ? config.segments : String(config.segments).split(',');
        try {
            state.segments = srPolicy.normalizeSrPolicyPath({ segments }).segments;
        } catch (error) {
            invalid('segments', error.message);
        }
        if (state.bindingSid && typeof state.segments[0] === 'number')
            invalid('bindingSid', 'SRv6 Binding SID 需要 SRv6 段列表');
        // Even the shortest explicit segment consumes 13 octets including its sub-TLV header.
        if (
            state.segments.length * (typeof state.segments[0] === 'number' ? MPLS_SEGMENT_BYTES : SRV6_SEGMENT_BYTES) >
            MAX_UPDATE_BYTES
        )
            invalid('segments', '段列表超出 4096 字节 BGP UPDATE 上限');
    }
    return state;
}

// RFC 9857 §§3–4. Only the descriptor fields participate in route identity.
function validatePolicy(config) {
    const { count, fixed } = getBase(config);
    if (
        fixed.routeType !== NLRI.SR_POLICY ||
        Number(config.protocolId ?? PROTOCOL.SEGMENT_ROUTING) !== PROTOCOL.SEGMENT_ROUTING
    )
        invalid('protocolId', 'SR Policy Candidate Path 要求 Protocol-ID 9 (Segment Routing)');
    const protocolOrigin = integer(
        config.protocolOrigin ?? ORIGIN.BGP,
        'protocolOrigin',
        ORIGIN.PCEP,
        ORIGIN.CONFIGURED
    );
    const configured = protocolOrigin === ORIGIN.CONFIGURED;
    Object.assign(fixed, {
        protocolId: PROTOCOL.SEGMENT_ROUTING,
        asn: integer(config.asn, 'asn', 1),
        routerId: policyAddress(config.routerId, 'routerId', IPV4_BITS),
        headend: policyAddress(config.headend, 'headend'),
        protocolOrigin,
        endpoint: policyAddress(config.endpoint, 'endpoint', undefined, true),
        color: integer(config.color, 'color', 1),
        // RFC 9256 §2.4 defaults both identifiers to zero for local configuration.
        originatorAs: integer(config.originatorAs ?? (protocolOrigin !== ORIGIN.BGP ? 0 : undefined), 'originatorAs'),
        originatorAddress: policyAddress(
            config.originatorAddress ?? (configured ? '0.0.0.0' : undefined),
            'originatorAddress',
            undefined,
            configured
        )
    });
    const discriminator = integer(config.discriminator ?? 0, 'discriminator');
    if (count - 1 > UINT32 - discriminator) invalid('count', 'Discriminator 递增超出范围');
    const state = policyState(config);
    const at = index => {
        if (!Number.isSafeInteger(index) || index < 0 || index >= count) invalid('count', 'BGP-LS 路由序号超出范围');
        return { ...fixed, ...state, discriminator: discriminator + index };
    };
    const range = {
        signature: JSON.stringify(fixed),
        count: BigInt(count),
        start: [BigInt(discriminator)],
        step: [1n],
        format: ([value]) => 'SR Policy · ' + fixed.endpoint + ' · Color ' + fixed.color + ' · Discriminator ' + value
    };
    return { count, at, range };
}

module.exports = { validatePolicy };
