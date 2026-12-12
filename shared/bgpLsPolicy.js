const fields = require('./bgpLsFields.js');
const srPolicy = require('./bgpSrPolicy.js');

const { address, integer, invalid, present, getBase, UINT32 } = fields;

function policyAddress(value, field, bits = String(value).includes(':') ? 128 : 32, allowZero = false) {
    const ip = address(value, field, bits);
    if (['multicast', 'broadcast'].includes(ip.range()) || (!allowZero && ip.range() === 'unspecified'))
        invalid(field, field + ' 需要有效的单播地址');
    return ip.toString();
}

function policyState(config) {
    const state = { preference: integer(config.preference ?? 100, 'preference'), segments: [] };
    for (const key of ['candidateName', 'policyName']) {
        if (!present(config[key])) continue;
        if (typeof config[key] !== 'string' || !/^[\x20-\x7e]{1,255}$/.test(config[key]))
            invalid(key, key + ' 需要 1–255 个可打印 ASCII 字符');
        state[key] = config[key];
    }
    if (present(config.bindingSid)) state.bindingSid = policyAddress(config.bindingSid, 'bindingSid', 128);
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
        if (state.segments.length * (typeof state.segments[0] === 'number' ? 13 : 25) > 4096)
            invalid('segments', '段列表超出 4096 字节 BGP UPDATE 上限');
    }
    return state;
}

// RFC 9857 §§3–4. Only the descriptor fields participate in route identity.
function validatePolicy(config) {
    const { count, fixed } = getBase(config);
    if (fixed.routeType !== 5 || Number(config.protocolId ?? 9) !== 9)
        invalid('protocolId', 'SR Policy Candidate Path 要求 Protocol-ID 9 (Segment Routing)');
    const protocolOrigin = integer(config.protocolOrigin ?? 2, 'protocolOrigin', 1, 3);
    const configured = protocolOrigin === 3;
    Object.assign(fixed, {
        protocolId: 9,
        asn: integer(config.asn, 'asn', 1),
        routerId: policyAddress(config.routerId, 'routerId', 32),
        headend: policyAddress(config.headend, 'headend'),
        protocolOrigin,
        endpoint: policyAddress(config.endpoint, 'endpoint', undefined, true),
        color: integer(config.color, 'color', 1),
        // RFC 9256 §2.4 defaults both identifiers to zero for local configuration.
        originatorAs: integer(config.originatorAs ?? (protocolOrigin !== 2 ? 0 : undefined), 'originatorAs'),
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
