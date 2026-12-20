const parser = require('./bgpCommunityParser.js');
const {
    TYPE,
    SUBTYPE,
    EVPN_SUBTYPE,
    EXPERIMENTAL,
    NON_TRANSITIVE,
    DSCP_MASK,
    COLOR_ONLY_BITS,
    MAX_UINT32,
    MAX_UINT16,
    MAX_OCTET,
    OCTET_BITS,
    HEX_DIGITS_PER_BYTE,
    WORD_BYTES,
    STANDARD_BYTES,
    EXTENDED_BYTES,
    HEADER_BYTES
} = parser.communityWire;
const VALUE_BYTES = EXTENDED_BYTES - HEADER_BYTES;
const HEADER_DIGITS = HEADER_BYTES * HEX_DIGITS_PER_BYTE;
const VALUE_DIGITS = VALUE_BYTES * HEX_DIGITS_PER_BYTE;
const MAX_VALUE = 2 ** (VALUE_BYTES * OCTET_BITS) - 1;
const IPV4_BYTES = 4;
const SUBTYPES = { rt: SUBTYPE.RT, soo: SUBTYPE.SOO, redirect: SUBTYPE.REDIRECT };
// Link Bandwidth and FlowSpec rate actions use a 16-bit identifier and a network-order float32.
const rateHeaders = new Map([
    ['bandwidth', [NON_TRANSITIVE, SUBTYPE.BANDWIDTH]],
    ['bandwidth-transitive', [TYPE.AS2, SUBTYPE.BANDWIDTH]],
    ['traffic-rate', [EXPERIMENTAL, SUBTYPE.TRAFFIC_RATE]],
    ['traffic-rate-packets', [EXPERIMENTAL, SUBTYPE.TRAFFIC_RATE_PACKETS]]
]);
const scenarioByType = new Map([
    ['color', { label: 'Color', header: [TYPE.OPAQUE, SUBTYPE.COLOR], max: MAX_UINT32 }],
    ['encap', { label: 'Encapsulation', header: [TYPE.OPAQUE, SUBTYPE.ENCAPSULATION], max: MAX_UINT16 }],
    ['traffic-marking', { label: 'DSCP', header: [EXPERIMENTAL, SUBTYPE.TRAFFIC_MARKING], max: DSCP_MASK }],
    [
        'ovs',
        { label: 'Origin Validation State', header: [TYPE.NON_TRANSITIVE_OPAQUE, SUBTYPE.ORIGIN_VALIDATION], max: 2 }
    ]
]);

function unsignedInteger(value, max, label) {
    const text = String(value ?? '');
    const number = Number(text);
    if (!/^\d+$/.test(text) || !Number.isInteger(number) || number > max) {
        throw new Error(`${label}范围为 0 ~ ${max}`);
    }
    return number;
}

function parseBase(value) {
    const text = String(value ?? '').trim();
    if (text.includes('.')) {
        const parts = text.split('.');
        if (parts.length !== IPV4_BYTES) throw new Error('Extended Community请输入有效的IPv4地址');
        const bytes = parts.map(part => unsignedInteger(part, MAX_OCTET, 'Extended Community IPv4地址'));
        return { canonical: bytes.join('.'), type: TYPE.IPV4, bytes, maxAssigned: MAX_UINT16 };
    }
    const number = unsignedInteger(text, MAX_UINT32, 'Extended Community ASN');
    const type = number <= MAX_UINT16 ? TYPE.AS2 : TYPE.AS4;
    return { canonical: `${number}`, type, number, maxAssigned: type === TYPE.AS2 ? MAX_UINT32 : MAX_UINT16 };
}

function unsignedBytes(value, size) {
    const bytes = Array(size).fill(0);
    for (let index = size - 1; index >= 0; index -= 1) {
        bytes[index] = value % (MAX_OCTET + 1);
        value = Math.floor(value / (MAX_OCTET + 1));
    }
    return bytes;
}

function parseRate(subtype, parts) {
    const id = parts.length === 3 ? unsignedInteger(parts[1], MAX_UINT16, 'Extended Community ASN / ID') : 0;
    const text = parts[parts.length - 1];
    const number = Number(text);
    if (
        !/^(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i.test(text) ||
        !Number.isFinite(Math.fround(number)) ||
        (Math.fround(number) === 0 && /[1-9]/.test(text.split(/e/i)[0]))
    )
        throw new Error('Extended Community 带宽或速率必须是非负且在单精度浮点数范围内的数值');
    const bytes = new Uint8Array(Float32Array.BYTES_PER_ELEMENT);
    new DataView(bytes.buffer).setFloat32(0, number, false);
    const prefix = `${subtype}:${id}`;
    return {
        canonical: `${prefix}:${number}`,
        prefix,
        number,
        max: Number.MAX_SAFE_INTEGER,
        bytes: [...rateHeaders.get(subtype), ...unsignedBytes(id, WORD_BYTES), ...bytes]
    };
}

function formatMac(number) {
    return number.toString(16).padStart(VALUE_DIGITS, '0').match(/../g).join(':');
}

function parseEntry(value) {
    const parts = value.split(':');
    const subtype = parts[0].toLowerCase();
    if (subtype === 'hex') {
        if (parts.length !== 2 || !/^[\da-f]{16}$/i.test(parts[1])) {
            throw new Error('Extended Community原始值必须是8字节（16个十六进制字符）');
        }
        const hex = parts[1].toLowerCase();
        return {
            canonical: `hex:${hex}`,
            prefix: `hex:${hex.slice(0, HEADER_DIGITS)}`,
            number: parseInt(hex.slice(HEADER_DIGITS), 16),
            max: MAX_VALUE,
            bytes: Array.from({ length: EXTENDED_BYTES }, (_, index) =>
                parseInt(hex.slice(index * HEX_DIGITS_PER_BYTE, (index + 1) * HEX_DIGITS_PER_BYTE), 16)
            )
        };
    }
    if (rateHeaders.has(subtype) && (parts.length === 2 || parts.length === 3)) return parseRate(subtype, parts);
    if (subtype === 'router-mac') {
        if (parts.length !== VALUE_BYTES + 1 || parts.slice(1).some(byte => !/^[\da-f]{2}$/i.test(byte)))
            throw new Error('Extended Community Router MAC 必须为 6 字节，例如 00:11:22:33:44:55');
        const bytes = parts.slice(1).map(byte => parseInt(byte, 16));
        return {
            canonical: value.toLowerCase(),
            prefix: subtype,
            number: parseInt(parts.slice(1).join(''), 16),
            max: MAX_VALUE,
            bytes: [TYPE.EVPN, EVPN_SUBTYPE.ROUTER_MAC, ...bytes]
        };
    }
    const scenario = scenarioByType.get(subtype);
    if ((subtype === 'color' || subtype === 'mac-mobility') && parts.length === 3) {
        const isColor = subtype === 'color';
        const flags = isColor
            ? unsignedInteger(parts[1], (1 << COLOR_ONLY_BITS) - 1, 'Extended Community Color CO')
            : unsignedInteger(
                  /^0x[\da-f]+$/i.test(parts[1]) ? Number(parts[1]) : parts[1],
                  MAX_OCTET,
                  'Extended Community MAC Mobility Flags'
              );
        const number = unsignedInteger(parts[2], MAX_UINT32, `Extended Community ${subtype}`);
        const prefix = isColor && !flags ? subtype : `${subtype}:${flags}`;
        // CO occupies the top two bits of the 16-bit Color Flags field.
        const header = isColor
            ? [...scenario.header, flags << (OCTET_BITS - COLOR_ONLY_BITS), 0]
            : [TYPE.EVPN, EVPN_SUBTYPE.MOBILITY, flags, 0];
        return {
            canonical: `${prefix}:${number}`,
            prefix,
            number,
            max: MAX_UINT32,
            bytes: [...header, ...unsignedBytes(number, STANDARD_BYTES)]
        };
    }
    if (scenario && parts.length === 2) {
        const number = unsignedInteger(parts[1], scenario.max, `Extended Community ${scenario.label}`);
        return {
            canonical: `${subtype}:${number}`,
            prefix: subtype,
            number,
            max: scenario.max,
            bytes: [...scenario.header, ...unsignedBytes(number, VALUE_BYTES)]
        };
    }
    if (!Object.prototype.hasOwnProperty.call(SUBTYPES, subtype) || parts.length !== 3) {
        throw new Error('Extended Community格式错误，请按输入格式表填写');
    }
    const base = parseBase(parts[1]);
    const assigned = unsignedInteger(parts[2], base.maxAssigned, 'Extended Community数值');
    const administrator =
        base.bytes || unsignedBytes(base.number, base.type === TYPE.AS2 ? WORD_BYTES : STANDARD_BYTES);
    return {
        canonical: `${subtype}:${base.canonical}:${assigned}`,
        prefix: `${subtype}:${base.canonical}`,
        number: assigned,
        max: base.maxAssigned,
        bytes: [
            subtype === 'redirect' ? EXPERIMENTAL | base.type : base.type,
            SUBTYPES[subtype],
            ...administrator,
            ...unsignedBytes(assigned, base.type === TYPE.AS2 ? STANDARD_BYTES : WORD_BYTES)
        ]
    };
}

function parseEntries(value) {
    const inputs = value === undefined || value === null ? [] : Array.isArray(value) ? value : [value];
    return inputs.flatMap(input => {
        if (typeof input !== 'string') throw new Error('Extended Community条目必须为字符串');
        return input.trim().split(/\s+/).filter(Boolean).map(parseEntry);
    });
}

function normalizeExtendedCommunities(value) {
    return parseEntries(value).map(entry => entry.canonical);
}

function encodeExtendedCommunities(value) {
    return parseEntries(value).flatMap(entry => entry.bytes);
}

function extendedCommunityHex(value) {
    return parseEntry(value)
        .bytes.map(byte => byte.toString(16).padStart(HEX_DIGITS_PER_BYTE, '0'))
        .join('');
}

// Older workspaces stored the administrator, CO and numeric bounds separately.
function extendedCommunityInput(rule, key, defaults) {
    const field = `${key}Entry`;
    if (rule[field] !== undefined) return rule[field];
    const value = rule[key];
    if (value === undefined || value === null || value === '') return '';
    const subtype = String(rule.subtype ?? defaults.subtype).toLowerCase();
    if (subtype === 'color' && rule.colorOnly !== undefined) return `color:${rule.colorOnly}:${value}`;
    if (scenarioByType.has(subtype)) return `${subtype}:${value}`;
    return `${subtype}:${rule.base ?? defaults.base}:${value}`;
}

function getExtendedCommunityGenerator(rule, defaults) {
    const read = key => {
        const entry = String(extendedCommunityInput(rule, key, defaults) ?? '').trim();
        if (!entry) throw new Error('请填写完整的扩展团体条目');
        const parsed = parseEntry(entry);
        if (!Number.isSafeInteger(parsed.number)) throw new Error('扩展团体递增和随机模式的数值必须为安全整数');
        return parsed;
    };
    const first = read(rule.mode === 'increment' ? 'start' : 'min');
    const generator = { prefix: first.prefix, max: first.max, start: first.number };
    if (rule.mode === 'random') {
        const last = read('max');
        if (first.prefix !== last.prefix) throw new Error('扩展团体随机范围两端必须具有相同的类型和固定字段');
        generator.end = last.number;
    }
    return generator;
}

function formatGeneratedCommunity(prefix, number) {
    if (prefix === 'router-mac') return `router-mac:${formatMac(number)}`;
    return prefix.startsWith('hex:') ? prefix + number.toString(16).padStart(VALUE_DIGITS, '0') : `${prefix}:${number}`;
}

function getExtendedCommunityValueRange(base) {
    return [0, parseBase(base).maxAssigned];
}

module.exports = {
    extendedCommunityInput,
    formatGeneratedCommunity,
    normalizeExtendedCommunities,
    encodeExtendedCommunities,
    extendedCommunityHex,
    getExtendedCommunityGenerator,
    getExtendedCommunityValueRange
};
