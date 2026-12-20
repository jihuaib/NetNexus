const MAX_UINT32 = 0xffffffff;
const MAX_UINT16 = 0xffff;
const MAX_OCTET = 0xff;
const IPV4_OCTETS = 4;
const RD_TYPE = { AS2: 0, IPV4: 1, AS4: 2 };

function unsignedInteger(value, max, label) {
    const text = String(value ?? '');
    const number = Number(text);
    if (!/^\d+$/.test(text) || !Number.isInteger(number) || number > max) throw new Error(`${label}范围为 0 ~ ${max}`);
    return number;
}

function parseBase(value) {
    const text = String(value ?? '').trim();
    if (text.includes('.')) {
        const parts = text.split('.');
        if (parts.length !== IPV4_OCTETS) throw new Error('RD请输入有效的IPv4地址');
        const bytes = parts.map(part => unsignedInteger(part, MAX_OCTET, 'RD IPv4地址'));
        return { base: bytes.join('.'), type: RD_TYPE.IPV4, maxAssigned: MAX_UINT16 };
    }
    const number = unsignedInteger(text, MAX_UINT32, 'RD ASN');
    const type = number <= MAX_UINT16 ? RD_TYPE.AS2 : RD_TYPE.AS4;
    return { base: `${number}`, type, maxAssigned: type === RD_TYPE.AS2 ? MAX_UINT32 : MAX_UINT16 };
}

function composeRouteDistinguisher(base, assigned) {
    const parsed = parseBase(base);
    return `${parsed.base}:${unsignedInteger(assigned, parsed.maxAssigned, 'RD数值')}`;
}

function parseRouteDistinguisher(value) {
    const parts = String(value ?? '')
        .trim()
        .split(':');
    if (parts.length !== 2) throw new Error('RD格式应为 ASN:数值或IPv4:数值');
    const parsed = parseBase(parts[0]);
    const assigned = unsignedInteger(parts[1], parsed.maxAssigned, 'RD数值');
    return { ...parsed, assigned, canonical: `${parsed.base}:${assigned}` };
}

function normalizeRouteDistinguisher(value) {
    return parseRouteDistinguisher(value).canonical;
}

function getRouteDistinguisherValueRange(base) {
    return [0, parseBase(base).maxAssigned];
}

module.exports = {
    RD_TYPE,
    normalizeRouteDistinguisher,
    parseRouteDistinguisher,
    getRouteDistinguisherValueRange,
    composeRouteDistinguisher
};
