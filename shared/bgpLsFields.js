const ipaddr = require('ipaddr.js');
const rdCodec = require('./bgpRouteDistinguisher.js');

const UINT32 = 0xffffffff;
const present = value => value !== '' && value !== null && value !== undefined;

function invalid(field, message) {
    const error = new Error(message);
    error.field = field;
    throw error;
}

function integer(value, field, min = 0, max = UINT32) {
    const text = String(value ?? '').trim();
    const n = Number(text);
    if (!/^\d+$/.test(text) || !Number.isSafeInteger(n) || n < min || n > max)
        invalid(field, `${field} 范围为 ${min}–${max}`);
    return n;
}

function instanceId(value = '0') {
    const text = String(value).trim();
    if (
        (typeof value === 'number' && !Number.isSafeInteger(value)) ||
        !/^(?:\d{1,20}|0x[\da-f]{1,16})$/i.test(text) ||
        BigInt(text) >= 1n << 64n
    )
        invalid('identifier', 'Identifier 需要 64 位无符号整数，可用 0x 前缀表示十六进制');
    return '0x' + BigInt(text).toString(16).padStart(16, '0');
}

function address(value, field, bits) {
    const text = String(value ?? '').trim();
    const valid = bits === 32 ? ipaddr.IPv4.isValidFourPartDecimal(text) : ipaddr.IPv6.isValid(text);
    if (!valid || text.includes('%')) invalid(field, `${field} 需要有效的 IPv${bits === 32 ? '4' : '6'} 地址`);
    return ipaddr.parse(text);
}

function getBase(config) {
    const count = integer(config.count ?? 1, 'count', 1, Number.MAX_SAFE_INTEGER);
    const routeType = integer(config.routeType, 'routeType', 1, 6);
    const fixed = { routeType, identifier: instanceId(config.identifier), vpn: config.vpn === true };
    if (Number(config.pathId ?? 0) !== 0) invalid('pathId', 'BGP-LS 尚不支持 ADD-PATH');
    if (fixed.vpn) {
        try {
            fixed.rd = rdCodec.normalizeRouteDistinguisher(config.rd);
        } catch (error) {
            invalid('rd', error.message);
        }
    }
    return { count, fixed };
}

module.exports = { UINT32, present, invalid, integer, instanceId, address, getBase };
