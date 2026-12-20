const ipaddr = require('ipaddr.js');
const OCTET_BITS = 8;
const OCTET_MASK = 0xff;
const IPV4_BYTES = 4;
const IPV6_BYTES = 16;
const IPV6_SEGMENT_BYTES = 2;
const HEX_RADIX = 16;

/**
 * 将一个 16 位无符号整数转换为两个字节（Big Endian）
 * @param {number} value - 0~65535
 * @returns {number[]} - 两个字节的数组 [high, low]
 */
function writeUInt16(value) {
    return [(value >> OCTET_BITS) & OCTET_MASK, value & OCTET_MASK];
}

function writeUInt24(value) {
    return [(value >> (2 * OCTET_BITS)) & OCTET_MASK, (value >> OCTET_BITS) & OCTET_MASK, value & OCTET_MASK];
}

/**
 * 将一个 32 位无符号整数转换为四个字节（Big Endian）
 * @param {number} value - 0~2^32-1
 * @returns {number[]} - 四个字节的数组
 */
function writeUInt32(value) {
    return [
        (value >> (3 * OCTET_BITS)) & OCTET_MASK,
        (value >> (2 * OCTET_BITS)) & OCTET_MASK,
        (value >> OCTET_BITS) & OCTET_MASK,
        value & OCTET_MASK
    ];
}

/**
 * 通用 IP 转字节（支持 IPv4 和 IPv6）
 * @param {string} ip - IP 地址字符串
 * @returns {number[]} - IPv4 返回 4 字节，IPv6 返回 16 字节
 */
function ipToBytes(ip) {
    const addr = ipaddr.parse(ip);
    return addr.toByteArray();
}

function prefixBytes(buffer, length, width) {
    const result = Buffer.alloc(width);
    buffer.copy(result, 0, 0, buffer.length);
    const fullBytes = Math.floor(length / OCTET_BITS);
    const remainingBits = length % OCTET_BITS;
    if (remainingBits > 0 && fullBytes < width) {
        result[fullBytes] &= OCTET_MASK << (OCTET_BITS - remainingBits);
    }
    return result;
}

function ipv4BufferToString(buffer, length) {
    return Array.from(prefixBytes(buffer, length, IPV4_BYTES)).join('.');
}

function ipv6BufferToString(buffer, length) {
    const ipBuffer = prefixBytes(buffer, length, IPV6_BYTES);
    const segments = [];
    for (let i = 0; i < IPV6_BYTES; i += IPV6_SEGMENT_BYTES) {
        segments.push(ipBuffer.readUInt16BE(i).toString(HEX_RADIX));
    }

    // 简化为 "::" 格式
    return segments
        .join(':')
        .replace(/(^|:)0(:0)+(:|$)/, '::')
        .replace(/:{3,}/g, '::');
}

function getNetworkAddress(ip, prefixLen) {
    const parsedIp = ipaddr.parse(ip);

    if (parsedIp.kind() === 'ipv4') {
        const ipInt = parsedIp.toByteArray().reduce((acc, byte) => (acc << OCTET_BITS) + byte, 0);
        const mask = ~(2 ** (IPV4_BYTES * OCTET_BITS - prefixLen) - 1) >>> 0;
        const networkInt = ipInt & mask;
        const bytes = writeUInt32(networkInt);
        return `${bytes.join('.')}/${prefixLen}`;
    } else if (parsedIp.kind() === 'ipv6') {
        const newBytes = parsedIp.toByteArray().map((byte, index) => {
            const firstBit = index * OCTET_BITS;
            if (firstBit + OCTET_BITS <= prefixLen) return byte;
            if (firstBit < prefixLen) return byte & (OCTET_MASK << (OCTET_BITS - Math.ceil(prefixLen - firstBit)));
            return 0;
        });

        const addr = ipaddr.fromByteArray(newBytes);
        return `${addr.toNormalizedString()}/${prefixLen}`;
    }

    return null;
}

module.exports = {
    writeUInt16,
    writeUInt24,
    writeUInt32,
    ipToBytes,
    ipv4BufferToString,
    ipv6BufferToString,
    getNetworkAddress
};
