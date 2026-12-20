const ipaddr = require('ipaddr.js');
const BgpConst = require('../../../const/bgpConst');
const { writeUInt32 } = require('../../ipUtils');

const { IP_HOST_LEN: IPV4_BITS, IPV6_HOST_LEN: IPV6_BITS, IPV6_HOST_BYTE_LEN: IPV6_BYTES } = BgpConst;
const OCTET_BITS = 8;
const OCTET_SHIFT = BigInt(OCTET_BITS);
const OCTET_RADIX = 1n << OCTET_SHIFT;
const OCTET_MASK = OCTET_RADIX - 1n;
const DEFAULT_IP_STEP = 1;
const DEFAULT_PATH_ID = 0;

const QP_RANGE_START_BITS = [64, 80, 92, 96, 112];

function validateQpIpGenerationMode(config) {
    if (
        config.ipGenerationMode !== undefined &&
        !['fixed', 'increment', 'rangeIncrement'].includes(config.ipGenerationMode)
    )
        throw new Error(`QP IP生成方式不支持: ${config.ipGenerationMode}`);
}

/** Iterate QP DIP templates without retaining the generated routes. */
function* iterateQpRouteIpInputs(config, ipType) {
    validateQpIpGenerationMode(config);
    if (Array.isArray(config.routes)) {
        yield* config.routes;
        return;
    }

    const rangeIncrementIp = config.ipGenerationMode === 'rangeIncrement';
    const bits = ipType === BgpConst.IP_TYPE.IPV6 ? IPV6_BITS : IPV4_BITS;
    const mask = Number(config.mask);
    const rangeStartBit = Number(config.ipRangeStartBit);
    if (rangeIncrementIp && ipType !== BgpConst.IP_TYPE.IPV6) throw new Error('QP指定范围递增仅支持IPv6地址族');
    if (rangeIncrementIp && mask !== IPV6_BITS) throw new Error(`QP指定范围递增IPv6主机路由掩码必须为${IPV6_BITS}`);
    if (rangeIncrementIp && !QP_RANGE_START_BITS.includes(rangeStartBit))
        throw new Error(
            `QP递增起始位必须为${QP_RANGE_START_BITS.slice(0, -1).join('、')}或${QP_RANGE_START_BITS[QP_RANGE_START_BITS.length - 1]}`
        );
    if (!Number.isInteger(mask) || mask < 0 || mask > bits) throw new Error('路由前缀长度无效');
    const address = ipaddr.parse(config.prefix);
    if ((address.kind() === 'ipv6' ? IPV6_BITS : IPV4_BITS) !== bits) throw new Error('路由前缀地址族无效');
    const count = Number(config.count);
    if (!Number.isSafeInteger(count) || count < 0) throw new Error('QP路由数量必须为非负安全整数');

    if (rangeIncrementIp) {
        const ipStep = Number(config.ipStep ?? DEFAULT_IP_STEP);
        if (!Number.isSafeInteger(ipStep) || ipStep <= 0) throw new Error('QP指定范围递增IP步长必须为正整数');
        const raw = address.toByteArray().reduce((value, byte) => value * OCTET_RADIX + BigInt(byte), 0n);
        const suffixMask = (1n << BigInt(IPV6_BITS - rangeStartBit)) - 1n;
        const remainingCount = (suffixMask - (raw & suffixMask)) / BigInt(ipStep) + 1n;
        if (BigInt(count) > remainingCount)
            throw new Error(`QP指定范围递增超出低位地址范围，当前起点及步长最多生成${remainingCount}条路由`);
        for (let index = 0; index < count; index += 1) {
            let value = raw + BigInt(index) * BigInt(ipStep);
            const bytes = Array(IPV6_BYTES).fill(0);
            for (let byte = IPV6_BYTES - 1; byte >= 0; byte -= 1) {
                bytes[byte] = Number(value & OCTET_MASK);
                value >>= OCTET_SHIFT;
            }
            yield { ip: ipaddr.fromByteArray(bytes).toString(), mask: IPV6_BITS };
        }
        return;
    }

    const mode = config.routeGrowthMode ?? BgpConst.BGP_QP_ROUTE_GROWTH_MODE.IP_DQPN;
    if (!Object.values(BgpConst.BGP_QP_ROUTE_GROWTH_MODE).includes(mode)) throw new Error('QP增长模式无效');
    const growIp = mode !== BgpConst.BGP_QP_ROUTE_GROWTH_MODE.DQPN;
    const ipStep = Number(config.ipStep ?? DEFAULT_IP_STEP);
    if (!Number.isSafeInteger(ipStep) || ipStep < 0) throw new Error('QP IP步长必须为非负整数');
    const networkStep = 1n << BigInt(bits - mask);
    const raw = address.toByteArray().reduce((value, byte) => value * OCTET_RADIX + BigInt(byte), 0n);
    const base = (raw / networkStep) * networkStep;
    const step = growIp ? networkStep * BigInt(ipStep) : 0n;
    if (base + BigInt(Math.max(count - 1, 0)) * step > (1n << BigInt(bits)) - 1n)
        throw new Error('路由前缀递增超出地址范围');
    for (let index = 0; index < count; index += 1) {
        let number = base + BigInt(index) * step;
        const bytes = Array(bits / OCTET_BITS).fill(0);
        for (let byte = bytes.length - 1; byte >= 0; byte -= 1) {
            bytes[byte] = Number(number & OCTET_MASK);
            number >>= OCTET_SHIFT;
        }
        yield { ip: ipaddr.fromByteArray(bytes).toString(), mask, rd: config.rd, pathId: DEFAULT_PATH_ID };
    }
}

function normalizeRouteCount(routeCnt) {
    const count = Number(routeCnt);
    if (!Number.isFinite(count) || count <= 0) {
        return 0;
    }

    return Math.floor(count);
}

function normalizeRouteStep(routeStep) {
    const step = Number(routeStep);
    if (!Number.isFinite(step) || step <= 0) {
        return DEFAULT_IP_STEP;
    }

    return Math.max(DEFAULT_IP_STEP, Math.floor(step));
}

/** Iterate generated networks without materializing the full range. */
function* iterateGeneratedRouteIp(routeType, routeIp, routeMask, routeCnt, routeStep = DEFAULT_IP_STEP) {
    const count = normalizeRouteCount(routeCnt);
    if (!count) return;
    const stepMultiplier = normalizeRouteStep(routeStep);

    if (routeType === BgpConst.IP_TYPE.IPV4) {
        const baseAddress = ipaddr.parse(routeIp);
        const baseBytes = baseAddress.toByteArray();
        const baseInt =
            (baseBytes[0] << (3 * OCTET_BITS)) |
            (baseBytes[1] << (2 * OCTET_BITS)) |
            (baseBytes[2] << OCTET_BITS) |
            baseBytes[3];

        const step = (routeMask === IPV4_BITS ? 1 : Math.pow(2, IPV4_BITS - routeMask)) * stepMultiplier;

        for (let i = 0; i < count; i++) {
            const currentInt = baseInt + i * step;
            const bytes = writeUInt32(currentInt);
            const ip = ipaddr.fromByteArray(bytes);
            const networkAddress = ipaddr.IPv4.networkAddressFromCIDR(`${ip}/${routeMask}`);
            yield { ip: networkAddress.toString(), mask: routeMask };
        }
    } else if (routeType === BgpConst.IP_TYPE.IPV6) {
        const baseAddress = ipaddr.parse(routeIp);
        const baseBytes = baseAddress.toByteArray();
        let baseBigInt = BigInt(0);
        for (let i = 0; i < IPV6_BYTES; i++) {
            baseBigInt = (baseBigInt << OCTET_SHIFT) + BigInt(baseBytes[i]);
        }

        const step = routeMask === IPV6_BITS ? 1n : 1n << BigInt(IPV6_BITS - routeMask);
        const effectiveStep = step * BigInt(stepMultiplier);

        for (let i = 0n; i < BigInt(count); i++) {
            const currentBigInt = baseBigInt + i * effectiveStep;
            const bytes = [];
            for (let j = IPV6_BYTES - 1; j >= 0; j--) {
                bytes[j] = Number((currentBigInt >> BigInt((IPV6_BYTES - 1 - j) * OCTET_BITS)) & OCTET_MASK);
            }
            const ip = ipaddr.fromByteArray(bytes);
            const networkAddress = ipaddr.IPv6.networkAddressFromCIDR(`${ip}/${routeMask}`);
            yield { ip: networkAddress.toString(), mask: routeMask };
        }
    }
}

function forEachGeneratedRouteIp(routeType, routeIp, routeMask, routeCnt, callback, routeStep = DEFAULT_IP_STEP) {
    if (typeof callback !== 'function') return 0;
    let index = 0;
    for (const route of iterateGeneratedRouteIp(routeType, routeIp, routeMask, routeCnt, routeStep)) {
        callback(route, index++);
    }
    return index;
}

/**
 * Generate a list of IP networks based on route type, IP, mask and count
 * @param {number} routeType - IP_TYPE.IPV4 or IP_TYPE.IPV6
 * @param {string} routeIp - Starting IP address
 * @param {number} routeMask - Network mask
 * @param {number} routeCnt - Number of routes to generate
 * @returns {Array} Array of objects containing IP and mask
 */
function genRouteIps(routeType, routeIp, routeMask, routeCnt) {
    const routes = [];
    forEachGeneratedRouteIp(routeType, routeIp, routeMask, routeCnt, route => {
        routes.push(route);
    });

    return routes;
}

module.exports = {
    genRouteIps,
    forEachGeneratedRouteIp,
    iterateGeneratedRouteIp,
    iterateQpRouteIpInputs,
    validateQpIpGenerationMode
};
