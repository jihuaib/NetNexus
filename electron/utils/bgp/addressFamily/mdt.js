const { isIPv4 } = require('net');
const { formatMdtPrefix } = require('../../../../shared/bgpNlriPrefix');
const { normalizeRouteDistinguisher } = require('../../../../shared/bgpRouteDistinguisher');
const { rdBufferToString, rdStringToBytes } = require('../bgpEncoding');
const { ipToBytes } = require('../../ipUtils');

// RFC 6037 section 4.4.1. The prefix length covers the RD, PE and group.
const MDT_BITS = 128;

function normalizeMdtRoute({ rd, originatingRouterIp, groupIp }) {
    const pe = parseInt(originatingRouterIp, 10);
    const group = parseInt(groupIp, 10);
    if (!isIPv4(originatingRouterIp) || pe === 0 || pe >= 224) throw new Error('PE Address 必须为 IPv4 单播地址');
    if (!isIPv4(groupIp) || group < 224 || group > 239) throw new Error('MDT Group 必须为 IPv4 组播地址');
    return { rd: normalizeRouteDistinguisher(rd), originatingRouterIp, groupIp };
}

function makeMdtRouteKey(route) {
    const { rd, originatingRouterIp, groupIp } = normalizeMdtRoute(route);
    return [rd, originatingRouterIp, groupIp].join('|');
}

function encodeMdtNlri(route) {
    const { rd, originatingRouterIp, groupIp } = normalizeMdtRoute(route);
    return Buffer.from([MDT_BITS, ...rdStringToBytes(rd), ...ipToBytes(originatingRouterIp), ...ipToBytes(groupIp)]);
}

function parseMdtNlri(buffer, position) {
    const length = buffer[position++];
    const end = position + Math.ceil(length / 8);
    const body = buffer.subarray(position, end);
    const route = { length, rawNlri: body.toString('hex') };
    try {
        if (length !== MDT_BITS || body.length !== MDT_BITS / 8) throw new Error('Invalid IPv4 MDT NLRI length');
        Object.assign(
            route,
            normalizeMdtRoute({
                rd: rdBufferToString(body.subarray(0, 8)),
                originatingRouterIp: body.subarray(8, 12).join('.'),
                groupIp: body.subarray(12).join('.')
            })
        );
        route.prefix = formatMdtPrefix(route);
    } catch (error) {
        route.valid = false;
        route.errors = [error.message];
    }
    return { position: end, route };
}

module.exports = { normalizeMdtRoute, makeMdtRouteKey, encodeMdtNlri, parseMdtNlri };
