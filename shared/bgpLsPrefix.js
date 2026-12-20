const linkState = require('./bgpLinkState.json');
const { NLRI } = linkState;
const RD_HEX_DIGITS = 16;
const routeTypes = {
    [NLRI.NODE]: 'Node',
    [NLRI.LINK]: 'Link',
    [NLRI.IPV4_PREFIX]: 'IPv4 Prefix',
    [NLRI.IPV6_PREFIX]: 'IPv6 Prefix',
    [NLRI.SR_POLICY]: 'SR Policy Candidate Path',
    [NLRI.SRV6_SID]: 'SRv6 SID'
};

function formatDescriptor(tlv) {
    const value = tlv.children?.length ? tlv.children.map(formatDescriptor).join(', ') : tlv.value;
    return `${tlv.typeName || tlv.type}=${value}`;
}

function formatBgpLsPrefix(route) {
    const type = routeTypes[route.routeType];
    if (!type) {
        // In BGP-LS-VPN the RD precedes even an unrecognized NLRI body.
        if (route.vpn && route.rd && route.rawNlri && route.routeType !== null && route.routeType !== undefined) {
            return `bgp-ls-vpn:type-${route.routeType}:0x${route.rawNlri.slice(RD_HEX_DIGITS)}`;
        }
        return '';
    }
    if (!Array.isArray(route.descriptors) || route.protocolId === null || route.protocolId === undefined) return '';
    const fields = [
        `${route.vpn ? 'bgp-ls-vpn' : 'bgp-ls'}:${type}`,
        `${route.protocol || route.protocolId} id=${route.identifier}`,
        ...route.descriptors.map(formatDescriptor)
    ];
    return fields.join(' · ');
}

module.exports = { formatBgpLsPrefix, routeTypes };
