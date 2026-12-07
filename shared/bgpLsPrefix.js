const routeTypes = { 1: 'Node', 2: 'Link', 3: 'IPv4 Prefix', 4: 'IPv6 Prefix' };

function formatDescriptor(tlv) {
    const value = tlv.children?.length ? tlv.children.map(formatDescriptor).join(', ') : tlv.value;
    return `${tlv.typeName || tlv.type}=${value}`;
}

function formatBgpLsPrefix(route) {
    const type = routeTypes[route.routeType];
    if (!type) {
        // In BGP-LS-VPN the RD precedes even an unrecognized NLRI body.
        if (route.vpn && route.rd && route.rawNlri && route.routeType != null) {
            return `bgp-ls-vpn:type-${route.routeType}:0x${route.rawNlri.slice(16)}`;
        }
        return '';
    }
    if (!Array.isArray(route.descriptors) || route.protocolId == null) return '';
    const fields = [
        `${route.vpn ? 'bgp-ls-vpn' : 'bgp-ls'}:${type}`,
        `${route.protocol || route.protocolId} id=${route.identifier}`,
        ...route.descriptors.map(formatDescriptor)
    ];
    return fields.join(' · ');
}

module.exports = { formatBgpLsPrefix, routeTypes };
