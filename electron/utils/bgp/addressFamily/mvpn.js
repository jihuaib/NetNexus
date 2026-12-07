const { decodeMvpnKey } = require('../../../../shared/bgpMvpnKey');
const BgpConst = require('../../../const/bgpConst');
const { ipToBytes } = require('../../ipUtils');
const { rdStringToBytes } = require('../bgpEncoding');
const { parseFallbackNlri, formatIpAddressList } = require('./common');

function encodeMvpnNlri(route, sourceAs = route.sourceAs, localIp) {
    const type = route.routeType;
    const types = BgpConst.BGP_MVPN_ROUTE_TYPE;
    const parts = [];
    if (type === types.LEAF_AD && route.leafRouteKey) {
        parts.push(Buffer.from(route.leafRouteKey, 'hex'), Buffer.from(ipToBytes(route.originatingRouterIp)));
    } else {
        parts.push(rdStringToBytes(route.rd));
        if ([types.INTER_AS_I_PMSI_AD, types.SHARED_TREE_JOIN, types.SOURCE_TREE_JOIN].includes(type)) {
            const asn = Buffer.alloc(4);
            asn.writeUInt32BE(sourceAs || 0);
            parts.push(asn);
        }
        if ([types.S_PMSI_AD, types.SOURCE_ACTIVE_AD, types.SHARED_TREE_JOIN, types.SOURCE_TREE_JOIN].includes(type)) {
            for (const address of [route.sourceIp, route.groupIp]) {
                const bytes = ipToBytes(address);
                parts.push(Buffer.from([bytes.length * 8, ...bytes]));
            }
        }
        if (type === types.INTRA_AS_I_PMSI_AD || type === types.S_PMSI_AD) {
            const origin = type === types.S_PMSI_AD ? route.originatingRouterIp || localIp : route.originatingRouterIp;
            parts.push(Buffer.from(ipToBytes(origin)));
        }
    }
    const body = Buffer.concat(parts);
    if (body.length > 255) throw new Error('MVPN NLRI长度不能超过255字节');
    return Buffer.concat([Buffer.from([type, body.length]), body]);
}

function parseMvpnNlri(buffer, position, afi) {
    const parsed = parseFallbackNlri(buffer, position);
    const key = decodeMvpnKey(parsed.route.routeType, parsed.route.rawNlri, afi);
    if (key) parsed.route.mvpnKey = key;
    return parsed;
}

function parseMvpnNextHop(buffer, position, nextHopLength) {
    return formatIpAddressList(buffer, position, nextHopLength);
}

module.exports = {
    encodeMvpnNlri,
    parseMvpnNlri,
    parseMvpnNextHop
};
