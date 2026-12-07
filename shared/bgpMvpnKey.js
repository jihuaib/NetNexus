// RFC 6514. Input is the route-type-specific value, without the type/length header.
function decodeMvpnKey(type, rawHex, afi) {
    const routeType = Number(type);
    const hex = String(rawHex ?? '').toLowerCase();
    if (![1, 2, 3, 4, 5, 6, 7].includes(routeType) || !/^(?:[0-9a-f]{2})+$/.test(hex)) return null;
    const addressBytes = Number(afi) === 1 ? 4 : Number(afi) === 2 ? 16 : 0;
    if (!addressBytes) return null;
    const bytes = Uint8Array.from(hex.match(/../g), value => parseInt(value, 16));
    const view = new DataView(bytes.buffer);
    let offset = 0;
    function address(size) {
        if (![4, 16].includes(size) || offset + size > bytes.length) return null;
        const start = offset;
        offset += size;
        if (size === 4) return bytes.subarray(start, offset).join('.');
        const words = [];
        for (let i = start; i < offset; i += 2) words.push(view.getUint16(i).toString(16));
        return words.join(':');
    }
    const result = { routeType };
    if (routeType === 4) {
        const keyEnd = 2 + bytes[1];
        if (![4, 16].includes(bytes.length - keyEnd) || bytes[0] === 4) return null;
        result.leafRouteKey = hex.slice(0, keyEnd * 2);
        result.leafRoute = decodeMvpnKey(bytes[0], hex.slice(4, keyEnd * 2), afi);
        result.rd = result.leafRoute?.rd;
        result.rdRaw = result.leafRoute?.rdRaw;
        offset = keyEnd;
        result.originatingRouterIp = address(bytes.length - offset);
        return result;
    }
    if (bytes.length < 8) return null;
    const rdType = view.getUint16(0);
    result.rdRaw = `raw:${hex.slice(0, 16)}`;
    if (rdType === 0) result.rd = `${view.getUint16(2)}:${view.getUint32(4)}`;
    else if (rdType === 1) result.rd = `${bytes.subarray(2, 6).join('.')}:${view.getUint16(6)}`;
    else if (rdType === 2) result.rd = `${view.getUint32(2)}:${view.getUint16(6)}`;
    else result.rd = result.rdRaw;
    offset = 8;
    if ([2, 6, 7].includes(routeType)) {
        if (offset + 4 > bytes.length) return null;
        result.sourceAs = view.getUint32(offset);
        offset += 4;
    }
    if ([3, 5, 6, 7].includes(routeType)) {
        for (const field of ['sourceIp', 'groupIp']) {
            const bits = bytes[offset++];
            if (bits !== 0 && bits !== addressBytes * 8) return null;
            result[field] = bits === 0 ? '*' : address(addressBytes);
            if (!result[field]) return null;
        }
    }
    if (routeType === 1 || routeType === 3) {
        result.originatingRouterIp = address(bytes.length - offset);
        if (!result.originatingRouterIp) return null;
    }
    return offset === bytes.length ? result : null;
}

module.exports = { decodeMvpnKey };
