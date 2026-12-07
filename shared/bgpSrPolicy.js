const MAX_UINT32 = 0xffffffff;
const IPV4_SR_POLICY = 19;

function invalid(field, message) {
    const error = new Error(message);
    error.field = field;
    throw error;
}

function integer(value, min, max, field, label) {
    const text = String(value ?? '').trim();
    const number = Number(text);
    if (!['string', 'number'].includes(typeof value) || !/^\d+$/.test(text) || number < min || number > max)
        invalid(field, `${label} 范围为 ${min}–${max}`);
    return number;
}

function ipv6(value, field, label, allowNull) {
    const text = String(value ?? '').trim();
    if (!/^[0-9a-f:.]+$/i.test(text)) invalid(field, `${label} 需要有效的 IPv6 地址`);
    // The WHATWG host parser canonicalizes bracketed IPv6 literals identically in Node and Chromium.
    let address;
    try {
        address = new URL(`http://[${text}]/`).hostname.slice(1, -1);
    } catch {
        invalid(field, `${label} 需要有效的 IPv6 地址`);
    }
    if (/^ff[\da-f]{2}:/.test(address)) invalid(field, `${label} 不能是组播地址`);
    if (!allowNull && address === '::') invalid(field, `${label} 不能是 ::`);
    return address;
}

function ipv4Endpoint(value) {
    const text = String(value ?? '').trim();
    const octets = text.split('.');
    if (octets.length !== 4 || octets.some(octet => !/^(0|[1-9]\d{0,2})$/.test(octet) || Number(octet) > 255))
        invalid('endpoint', 'Endpoint 需要有效的 IPv4 地址');
    const first = Number(octets[0]);
    if (first >= 224 && first <= 239) invalid('endpoint', 'Endpoint 不能是组播地址');
    if (text === '255.255.255.255') invalid('endpoint', 'Endpoint 不能是广播地址');
    return text;
}

function normalizeSrPolicyNlri(route, afi = Number(route.addressFamily) === IPV4_SR_POLICY ? 1 : 2) {
    return {
        distinguisher: integer(route.distinguisher, 0, MAX_UINT32, 'distinguisher', 'Distinguisher'),
        color: integer(route.color, 1, MAX_UINT32, 'color', 'Color'),
        endpoint: afi === 1 ? ipv4Endpoint(route.endpoint) : ipv6(route.endpoint, 'endpoint', 'Endpoint', true)
    };
}

function normalizeSid(value, field, label, binding = false) {
    if (typeof value === 'number' || (typeof value === 'string' && /^[-+]?\d+$/.test(value.trim()))) {
        return integer(value, binding ? 16 : 0, 0xfffff, field, `${label} 的 MPLS Label`);
    }
    return ipv6(value, field, label, binding);
}

function normalizeSrPolicyPath(route) {
    if (!Array.isArray(route.segments) || !route.segments.length) invalid('segments', '请至少填写一个段');
    let segmentType = route.segmentType;
    if (segmentType !== undefined && !['mpls', 'srv6'].includes(segmentType))
        invalid('segmentType', '请选择 MPLS Label 或 SRv6 SID');
    const segments = route.segments.map((value, i) => {
        const field = `segments.${i}`;
        const sid = normalizeSid(value, field, `第 ${i + 1} 个段`);
        const type = typeof sid === 'number' ? 'mpls' : 'srv6';
        segmentType ??= type;
        if (segmentType !== type)
            invalid(
                field,
                `该 Segment List 的第 ${i + 1} 个段应为 ${segmentType === 'mpls' ? 'MPLS Label' : 'SRv6 SID'}`
            );
        return sid;
    });
    const path = { segments };
    if (![undefined, null, ''].includes(route.preference))
        path.preference = integer(route.preference, 0, MAX_UINT32, 'preference', 'Preference');
    if (![undefined, null, ''].includes(route.weight))
        path.weight = integer(route.weight, 1, MAX_UINT32, 'weight', 'Weight');
    if (![undefined, null, ''].includes(route.bindingSid))
        path.bindingSid = normalizeSid(route.bindingSid, 'bindingSid', 'Binding SID', true);
    return path;
}

function normalizeSrPolicyRoute(route) {
    return { ...normalizeSrPolicyNlri(route), ...normalizeSrPolicyPath(route) };
}

const FIELD_KEYS = ['distinguisher', 'color', 'endpoint'];
const FIELD_LABELS = { distinguisher: 'Distinguisher', color: 'Color', endpoint: 'Endpoint' };

function getSrPolicyPattern(config, key) {
    return {
        mode: key === 'distinguisher' ? 'increment' : 'fixed',
        step: '1',
        repeat: 1,
        cycle: 0,
        ...config.srPolicyPatterns?.[key]
    };
}

function endpointNumber(address) {
    if (!address.includes(':')) return address.split('.').reduce((value, octet) => (value << 8n) | BigInt(octet), 0n);
    const [left, right = ''] = address.split('::');
    const words = left ? left.split(':') : [];
    const tail = right ? right.split(':') : [];
    return BigInt(
        '0x' +
            [...words, ...Array(8 - words.length - tail.length).fill('0'), ...tail]
                .map(word => word.padStart(4, '0'))
                .join('')
    );
}

function endpointString(value, ipv4) {
    if (ipv4) return [24n, 16n, 8n, 0n].map(shift => Number((value >> shift) & 255n)).join('.');
    const groups = value.toString(16).padStart(32, '0').match(/.{4}/g);
    return new URL(`http://[${groups.join(':')}]/`).hostname.slice(1, -1);
}

function sequenceField(config, key, start, count) {
    const { mode, step, repeat, cycle } = getSrPolicyPattern(config, key);
    const field = `srPolicyPatterns.${key}`;
    const label = FIELD_LABELS[key];
    if (mode === 'fixed') return { start, step: 0n, repeat: 1, cycle: 0 };
    if (mode !== 'increment') invalid(`${field}.mode`, `${label} 需要选择固定或递增`);
    const hold = integer(repeat, 1, MAX_UINT32 + 1, `${field}.repeat`, `${label} 每个值使用条数`);
    const wrap = integer(cycle, 0, MAX_UINT32 + 1, `${field}.cycle`, `${label} 循环取值数`);
    const text = String(step ?? '').trim();
    const ipv4 = Number(config.addressFamily) === IPV4_SR_POLICY;
    const max = key === 'endpoint' && !ipv4 ? (1n << 128n) - 1n : BigInt(MAX_UINT32);
    if (
        !['string', 'number'].includes(typeof step) ||
        (typeof step === 'number' && !Number.isSafeInteger(step)) ||
        text.length > 39 ||
        !/^\d+$/.test(text) ||
        BigInt(text) < 1n ||
        BigInt(text) > max
    )
        invalid(`${field}.step`, `${label} 步长范围为 1–${max}`);
    const increment = BigInt(text);
    const last = Math.floor((count - 1) / hold);
    const largest = start + increment * BigInt(wrap ? Math.min(last, wrap - 1) : last);
    if (largest > max)
        invalid('count', `${label} 递增超出 ${key === 'endpoint' ? (ipv4 ? 'IPv4 地址' : 'IPv6 地址') : '32 位'}范围`);
    if (key === 'endpoint') {
        if (ipv4) {
            // A large step may jump over 224/4 without generating a multicast endpoint.
            const multicast = 224n << 24n;
            const first =
                start >= multicast ? start : start + ((multicast - start + increment - 1n) / increment) * increment;
            if (first <= largest && first < 240n << 24n) invalid('count', 'Endpoint 递增进入 IPv4 组播地址范围');
            if (largest === max) invalid('count', 'Endpoint 递增至广播地址');
        } else if (largest >= 0xffn << 120n) invalid('count', 'Endpoint 递增进入 IPv6 组播地址范围');
    }
    return { start, step: increment, repeat: hold, cycle: wrap };
}

function gcd(a, b) {
    while (b) [a, b] = [b, a % b];
    return a;
}

// Only gaps smaller than count can cause duplicate keys.
function cappedLcm(a, b, count) {
    return Math.min(count, (a / gcd(a, b)) * b);
}

// An equal pair separated by gap requires the earlier index to be in each field's
// allowed interval modulo its repeat. At most two such intervals remain.
function matchingIndex(intervals, end) {
    if (!intervals.length) return 0;
    const [fast, slow] = intervals.sort((a, b) => a.repeat - b.repeat);
    if (!slow) return fast.low <= end ? fast.low : -1;
    const limit = cappedLcm(fast.repeat, slow.repeat, end + 1) - 1;
    for (let start = slow.low; start <= limit; start += slow.repeat) {
        const phase = start % fast.repeat;
        let match = start;
        if (phase < fast.low) match += fast.low - phase;
        if (phase > fast.high) match += fast.repeat - phase + fast.low;
        if (match <= Math.min(end, start + slow.high - slow.low)) return match;
    }
    return -1;
}

function duplicate(first, next) {
    invalid('count', `第 ${next + 1} 条与第 ${first + 1} 条的 NLRI 重复，请调整 Count 或字段规则`);
}

function validateDistinctFields(fields, count) {
    if (count === 1) return;
    const remaining = fields.filter(({ step, repeat, cycle }) => step && repeat < count && cycle !== 1);
    if (!remaining.some(field => field.repeat === 1)) duplicate(0, 1);

    // If a candidate gap is a multiple of repeat, the field can only return
    // to the same value on an exact multiple of its full cycle.
    let stride = 1;
    let index;
    while ((index = remaining.findIndex(field => stride % field.repeat === 0)) !== -1) {
        const [{ repeat, cycle }] = remaining.splice(index, 1);
        if (!cycle || cycle > Math.floor((count - 1) / repeat)) return;
        stride = cappedLcm(stride, repeat * cycle, count);
        if (stride === count) return;
    }
    if (!remaining.length) duplicate(0, stride);

    const periodic = [];
    let lastGap = count - 1;
    for (const { repeat, cycle } of remaining) {
        // A field that never wraps cannot match across different repeat blocks.
        const period = cycle && cycle <= Math.floor((count - 1) / repeat) ? repeat * cycle : 0;
        if (!period) lastGap = Math.min(lastGap, repeat - 1);
        periodic.push({ repeat, period });
    }

    // For an unaligned cycle, equal values can be less than one repeat apart
    // on either side of a full period. Skip whole impossible ranges of gaps.
    for (let gap = stride; gap <= lastGap; ) {
        let next = gap + stride;
        const intervals = [];
        for (const { repeat, period } of periodic) {
            const phase = period ? gap % period : gap;
            if (phase < repeat) intervals.push({ repeat, low: 0, high: repeat - phase - 1 });
            else if (phase > period - repeat) intervals.push({ repeat, low: period - phase, high: repeat - 1 });
            else next = Math.max(next, Math.ceil((gap - phase + period - repeat + 1) / stride) * stride);
        }
        if (intervals.length === periodic.length) {
            const first = matchingIndex(intervals, count - gap - 1);
            if (first !== -1) duplicate(first, first + gap);
        }
        gap = next;
    }
}

function fieldAt({ start, step, repeat, cycle }, index) {
    const group = Math.floor(index / repeat);
    return start + step * BigInt(cycle ? group % cycle : group);
}

function buildSrPolicySequence(config) {
    const count = integer(config.count ?? 1, 1, MAX_UINT32 + 1, 'count', 'Count');
    const base = normalizeSrPolicyNlri(config);
    const ipv4 = Number(config.addressFamily) === IPV4_SR_POLICY;
    const fields = FIELD_KEYS.map(key =>
        sequenceField(config, key, key === 'endpoint' ? endpointNumber(base.endpoint) : BigInt(base[key]), count)
    );
    validateDistinctFields(fields, count);
    return {
        count,
        fields,
        at(index) {
            if (!Number.isInteger(index) || index < 0 || index >= count) throw new RangeError('SR Policy 索引超出范围');
            return {
                distinguisher: Number(fieldAt(fields[0], index)),
                color: Number(fieldAt(fields[1], index)),
                endpoint: fields[2].step ? endpointString(fieldAt(fields[2], index), ipv4) : base.endpoint
            };
        }
    };
}

function validateSrPolicyCount(config) {
    return buildSrPolicySequence(config).count;
}

module.exports = {
    normalizeSrPolicyNlri,
    normalizeSrPolicyPath,
    normalizeSrPolicyRoute,
    getSrPolicyPattern,
    buildSrPolicySequence,
    validateSrPolicyCount
};
