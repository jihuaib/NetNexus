const addressFamilies = require('./bgpAddressFamilies.json');
const routeTypes = require('./bgpRouteTypes.json');
const rdCodec = require('./bgpRouteDistinguisher.js');
const { BGP_AFI_TYPE: AFI } = addressFamilies;
const { MVPN } = routeTypes;
const { RD_TYPE } = rdCodec;
const MVPN_TYPES = new Set(Object.values(MVPN));
const IPV4_BYTES = 4;
const IPV6_BYTES = 16;
const OCTET_BITS = 8;
const WORD_BYTES = Uint16Array.BYTES_PER_ELEMENT;
const AS_BYTES = Uint32Array.BYTES_PER_ELEMENT;
const RD_BYTES = 8;
const RD_LOCAL_OFFSET = RD_BYTES - WORD_BYTES;
const HEADER_BYTES = 2;
const HEX_PER_OCTET = 2;

// RFC 6514. Input is the route-type-specific value, without the type/length header.
function decodeMvpnKey(type, rawHex, afi) {
    const routeType = Number(type);
    const hex = String(rawHex ?? '').toLowerCase();
    if (!MVPN_TYPES.has(routeType) || !/^(?:[0-9a-f]{2})+$/.test(hex)) return null;
    const addressBytes = Number(afi) === AFI.AFI_IPV4 ? IPV4_BYTES : Number(afi) === AFI.AFI_IPV6 ? IPV6_BYTES : 0;
    if (!addressBytes) return null;
    const bytes = Uint8Array.from(hex.match(/../g), value => parseInt(value, 16));
    const view = new DataView(bytes.buffer);
    let offset = 0;
    function address(size) {
        if (![IPV4_BYTES, IPV6_BYTES].includes(size) || offset + size > bytes.length) return null;
        const start = offset;
        offset += size;
        if (size === IPV4_BYTES) return bytes.subarray(start, offset).join('.');
        const words = [];
        for (let i = start; i < offset; i += WORD_BYTES) words.push(view.getUint16(i).toString(16));
        return words.join(':');
    }
    const result = { routeType };
    if (routeType === MVPN.LEAF_AD) {
        const keyEnd = HEADER_BYTES + bytes[1];
        if (![IPV4_BYTES, IPV6_BYTES].includes(bytes.length - keyEnd) || bytes[0] === MVPN.LEAF_AD) return null;
        result.leafRouteKey = hex.slice(0, keyEnd * HEX_PER_OCTET);
        result.leafRoute = decodeMvpnKey(
            bytes[0],
            hex.slice(HEADER_BYTES * HEX_PER_OCTET, keyEnd * HEX_PER_OCTET),
            afi
        );
        result.rd = result.leafRoute?.rd;
        result.rdRaw = result.leafRoute?.rdRaw;
        offset = keyEnd;
        result.originatingRouterIp = address(bytes.length - offset);
        return result;
    }
    if (bytes.length < RD_BYTES) return null;
    const rdType = view.getUint16(0);
    result.rdRaw = `raw:${hex.slice(0, RD_BYTES * HEX_PER_OCTET)}`;
    if (rdType === RD_TYPE.AS2) result.rd = `${view.getUint16(WORD_BYTES)}:${view.getUint32(WORD_BYTES + WORD_BYTES)}`;
    else if (rdType === RD_TYPE.IPV4)
        result.rd = `${bytes.subarray(WORD_BYTES, RD_LOCAL_OFFSET).join('.')}:${view.getUint16(RD_LOCAL_OFFSET)}`;
    else if (rdType === RD_TYPE.AS4) result.rd = `${view.getUint32(WORD_BYTES)}:${view.getUint16(RD_LOCAL_OFFSET)}`;
    else result.rd = result.rdRaw;
    offset = RD_BYTES;
    if ([MVPN.INTER_AS_I_PMSI_AD, MVPN.SHARED_TREE_JOIN, MVPN.SOURCE_TREE_JOIN].includes(routeType)) {
        if (offset + AS_BYTES > bytes.length) return null;
        result.sourceAs = view.getUint32(offset);
        offset += AS_BYTES;
    }
    if ([MVPN.S_PMSI_AD, MVPN.SOURCE_ACTIVE_AD, MVPN.SHARED_TREE_JOIN, MVPN.SOURCE_TREE_JOIN].includes(routeType)) {
        for (const field of ['sourceIp', 'groupIp']) {
            const bits = bytes[offset++];
            if (bits !== 0 && bits !== addressBytes * OCTET_BITS) return null;
            result[field] = bits === 0 ? '*' : address(addressBytes);
            if (!result[field]) return null;
        }
    }
    if (routeType === MVPN.INTRA_AS_I_PMSI_AD || routeType === MVPN.S_PMSI_AD) {
        result.originatingRouterIp = address(bytes.length - offset);
        if (!result.originatingRouterIp) return null;
    }
    return offset === bytes.length ? result : null;
}

module.exports = { decodeMvpnKey };
