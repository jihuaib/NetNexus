const { EVPN } = require('../../../../shared/bgpRouteTypes.json');
const {
    OCTET_BITS,
    EVPN_ESI_BYTES,
    MPLS_ENTRY_BYTES,
    MPLS_LABEL_SHIFT,
    MPLS_BOTTOM_OF_STACK,
    MPLS_EXP_MASK,
    PREFIX_SID_TLV,
    SID_INFORMATION_SUB_TLV,
    SID_STRUCTURE_SUB_SUB_TLV
} = require('../bgpWire');
const SRV6_ENDPOINT_BEHAVIOR_NAMES = require('../../../../shared/bgpSrv6EndpointBehaviors.json');
const { formatEvpnPrefix } = require('../../../../shared/bgpNlriPrefix');
const BgpConst = require('../../../const/bgpConst');
const { ipv4BufferToString, ipv6BufferToString } = require('../../ipUtils');
const { rdBufferToString } = require('../bgpEncoding');
const { formatIpAddressList } = require('./common');
const { getBgpTunnelTypeName } = require('../../../../shared/bgpCommunityParser');

const MAC_BITS = 48;
const MAC_BYTES = MAC_BITS / OCTET_BITS;
const REGION_ID_BYTES = 8;
const ETHERNET_TAG_BYTES = 4;
const ADDRESS_LENGTH_BYTES = 1;
const SRV6_IMPLICIT_NULL = 3 << MPLS_LABEL_SHIFT;
// Route lengths exclude the route type and length octets.
const AUTO_DISCOVERY_BYTES = BgpConst.BGP_RD_LEN + EVPN_ESI_BYTES + ETHERNET_TAG_BYTES + MPLS_ENTRY_BYTES;
const MULTICAST_BASE_BYTES = BgpConst.BGP_RD_LEN + ETHERNET_TAG_BYTES + ADDRESS_LENGTH_BYTES;
const SEGMENT_BASE_BYTES = BgpConst.BGP_RD_LEN + EVPN_ESI_BYTES + ADDRESS_LENGTH_BYTES;
const PREFIX_BASE_BYTES = AUTO_DISCOVERY_BYTES + ADDRESS_LENGTH_BYTES;
const PREFIX_V4_BYTES = PREFIX_BASE_BYTES + 2 * BgpConst.IP_HOST_BYTE_LEN;
const PREFIX_V6_BYTES = PREFIX_BASE_BYTES + 2 * BgpConst.IPV6_HOST_BYTE_LEN;
const PER_REGION_BYTES = BgpConst.BGP_RD_LEN + ETHERNET_TAG_BYTES + REGION_ID_BYTES;

const EVPN_ROUTE_TYPE_NAMES = {
    [EVPN.AUTO_DISCOVERY]: 'Ethernet A-D',
    [EVPN.MAC_IP]: 'MAC/IP Advertisement',
    [EVPN.INCLUSIVE_MULTICAST]: 'Inclusive Multicast Ethernet Tag',
    [EVPN.ETHERNET_SEGMENT]: 'Ethernet Segment',
    [EVPN.IP_PREFIX]: 'IP Prefix',
    [EVPN.SELECTIVE_MULTICAST]: 'Selective Multicast Ethernet Tag',
    [EVPN.MEMBERSHIP_REPORT]: 'Multicast Membership Report Synch',
    [EVPN.LEAVE_SYNC]: 'Multicast Leave Synch',
    [EVPN.PER_REGION_I_PMSI_AD]: 'Per-Region I-PMSI A-D',
    [EVPN.S_PMSI_AD]: 'S-PMSI A-D',
    [EVPN.LEAF_AD]: 'Leaf A-D'
};

const BGP_TUNNEL_TYPE = {
    MPLS_IN_IP_WITH_IPSEC: 6,
    VXLAN: 8,
    NVGRE: 9,
    MPLS: 10,
    MPLS_IN_GRE: 11,
    VXLAN_GPE: 12,
    MPLS_IN_UDP: 13,
    GENEVE: 19
};

const EVPN_VNI_TUNNEL_TYPES = new Set([
    BGP_TUNNEL_TYPE.VXLAN,
    BGP_TUNNEL_TYPE.NVGRE,
    BGP_TUNNEL_TYPE.VXLAN_GPE,
    BGP_TUNNEL_TYPE.GENEVE
]);

const EVPN_MPLS_TUNNEL_TYPES = new Set([
    BGP_TUNNEL_TYPE.MPLS_IN_IP_WITH_IPSEC,
    BGP_TUNNEL_TYPE.MPLS,
    BGP_TUNNEL_TYPE.MPLS_IN_GRE,
    BGP_TUNNEL_TYPE.MPLS_IN_UDP
]);

const PMSI_TUNNEL_TYPE_NAMES = {
    0: 'No tunnel information',
    1: 'RSVP-TE P2MP LSP',
    2: 'mLDP P2MP LSP',
    3: 'PIM-SSM Tree',
    4: 'PIM-SM Tree',
    5: 'BIDIR-PIM Tree',
    6: 'Ingress Replication',
    7: 'mLDP MP2MP LSP'
};

const EXT_COMMUNITY_TYPE_TRANSITIVE_OPAQUE = 0x03;
const EXT_COMMUNITY_TYPE_NON_TRANSITIVE_OPAQUE = 0x43;
const EXT_COMMUNITY_SUB_TYPE_ENCAPSULATION = 0x0c;

const BGP_PREFIX_SID_TLV_TYPE_NAMES = {
    0: 'Reserved',
    [PREFIX_SID_TLV.LABEL_INDEX]: 'Label-Index',
    2: 'Deprecated',
    [PREFIX_SID_TLV.ORIGINATOR_SRGB]: 'Originator SRGB',
    [PREFIX_SID_TLV.SRV6_VPN]: 'SRv6-VPN SID (Deprecated)',
    [PREFIX_SID_TLV.SRV6_L3_SERVICE]: 'SRv6 L3 Service',
    [PREFIX_SID_TLV.SRV6_L2_SERVICE]: 'SRv6 L2 Service',
    [PREFIX_SID_TLV.SRV6_TRANSPORT]: 'SRv6 Transport',
    255: 'Reserved'
};

const SRV6_SERVICE_SUB_TLV_TYPE_NAMES = {
    [SID_INFORMATION_SUB_TLV]: 'SRv6 SID Information'
};

const SRV6_SERVICE_DATA_SUB_SUB_TLV_TYPE_NAMES = {
    [SID_STRUCTURE_SUB_SUB_TLV]: 'SRv6 SID Structure'
};

function getPmsiTunnelTypeName(tunnelType) {
    return PMSI_TUNNEL_TYPE_NAMES[tunnelType] || `Unknown (${tunnelType})`;
}

function getBgpPrefixSidTlvTypeName(type) {
    return BGP_PREFIX_SID_TLV_TYPE_NAMES[type] || `Unknown (${type})`;
}

function getSrv6ServiceSubTlvTypeName(type) {
    return SRV6_SERVICE_SUB_TLV_TYPE_NAMES[type] || `Unknown (${type})`;
}

function getSrv6ServiceDataSubSubTlvTypeName(type) {
    return SRV6_SERVICE_DATA_SUB_SUB_TLV_TYPE_NAMES[type] || `Unknown (${type})`;
}

function getSrv6EndpointBehaviorName(behavior) {
    return SRV6_ENDPOINT_BEHAVIOR_NAMES[behavior] || `Unknown (${behavior})`;
}

function getEvpnLabelTypeForTunnel(tunnelType) {
    if (EVPN_VNI_TUNNEL_TYPES.has(tunnelType)) {
        return 'vni';
    }
    if (EVPN_MPLS_TUNNEL_TYPES.has(tunnelType)) {
        return 'mpls';
    }
    return 'unknown';
}

function parseEvpnNextHop(buffer, position, nextHopLength) {
    return formatIpAddressList(buffer, position, nextHopLength);
}

function buildBgpTunnelEncapsulation(tunnelType, source) {
    const labelType = getEvpnLabelTypeForTunnel(tunnelType);
    return {
        source,
        tunnelType,
        tunnelTypeName: getBgpTunnelTypeName(tunnelType),
        labelType,
        isVni: labelType === 'vni',
        isMpls: labelType === 'mpls'
    };
}

function readEvpnRd(buffer, position, errors) {
    if (position + BgpConst.BGP_RD_LEN > buffer.length) {
        errors.push('EVPN RD is truncated');
        return {
            rd: null,
            position: buffer.length
        };
    }

    return {
        rd: rdBufferToString(buffer.subarray(position, position + BgpConst.BGP_RD_LEN)),
        position: position + BgpConst.BGP_RD_LEN
    };
}

function readEvpnBytes(buffer, position, length, fieldName, errors) {
    if (position + length > buffer.length) {
        errors.push(`EVPN ${fieldName} is truncated`);
    }

    const end = Math.min(position + length, buffer.length);
    return {
        value: buffer.subarray(position, end),
        position: end
    };
}

function formatColonHex(buffer) {
    return Array.from(buffer)
        .map(byte => byte.toString(16).padStart(2, '0'))
        .join(':');
}

function formatMacAddress(buffer) {
    return formatColonHex(buffer);
}

function formatEvpnLabel(label, labelType) {
    const mplsText = `MPLS ${label.mplsLabel}${label.bottom ? '(BOS)' : ''}`;
    if (labelType === 'vni') {
        return `VNI ${label.vni}`;
    }
    if (labelType === 'mpls') {
        return mplsText;
    }
    if (labelType === 'srv6') {
        return label.raw24 === SRV6_IMPLICIT_NULL ? 'SRv6 Implicit NULL (3)' : `SRv6 0x${label.rawHex}`;
    }
    return `${mplsText}/VNI ${label.vni}`;
}

function annotateEvpnLabel(label, encapsulation) {
    if (!label) {
        return null;
    }

    const labelType = encapsulation?.labelType || 'unknown';
    return {
        ...label,
        type: labelType,
        interpretation: labelType,
        display: formatEvpnLabel(label, labelType)
    };
}

function buildEvpnLabel(raw24) {
    const mplsLabel = raw24 >> MPLS_LABEL_SHIFT;
    const label = {
        label: mplsLabel,
        mplsLabel,
        vni: raw24,
        raw24,
        rawHex: raw24.toString(16).padStart(6, '0'),
        exp: (raw24 >> 1) & MPLS_EXP_MASK,
        bottom: Boolean(raw24 & MPLS_BOTTOM_OF_STACK)
    };

    return annotateEvpnLabel(label, null);
}

function readEvpnUint32(buffer, position, fieldName, errors) {
    if (position + 4 > buffer.length) {
        errors.push(`EVPN ${fieldName} is truncated`);
        return {
            value: null,
            position: buffer.length
        };
    }

    return {
        value: buffer.readUInt32BE(position),
        position: position + 4
    };
}

function readEvpnUint8(buffer, position, fieldName, errors) {
    if (position >= buffer.length) {
        errors.push(`EVPN ${fieldName} is truncated`);
        return {
            value: null,
            position: buffer.length
        };
    }

    return {
        value: buffer[position],
        position: position + 1
    };
}

function readEvpnLabel(buffer, position, fieldName, errors) {
    if (position + MPLS_ENTRY_BYTES > buffer.length) {
        errors.push(`EVPN ${fieldName} is truncated`);
        return {
            label: null,
            position: buffer.length
        };
    }

    const entry = buffer.readUIntBE(position, MPLS_ENTRY_BYTES);
    return {
        label: buildEvpnLabel(entry),
        position: position + MPLS_ENTRY_BYTES
    };
}

function readEvpnIpAddressField(buffer, position, fieldName, errors) {
    const lengthResult = readEvpnUint8(buffer, position, `${fieldName} Length`, errors);
    if (lengthResult.value === null) {
        return {
            length: null,
            ip: null,
            position: lengthResult.position
        };
    }

    const ipResult = parseEvpnIpByLength(buffer, lengthResult.position, lengthResult.value, fieldName, errors);
    return {
        length: lengthResult.value,
        ip: ipResult.ip,
        position: ipResult.position
    };
}

function parseEvpnMulticastSourceGroupOrigin(buffer, position, errors) {
    const sourceResult = readEvpnIpAddressField(buffer, position, 'Multicast Source Address', errors);
    position = sourceResult.position;
    const groupResult = readEvpnIpAddressField(buffer, position, 'Multicast Group Address', errors);
    position = groupResult.position;
    const originatorResult = readEvpnIpAddressField(buffer, position, 'Originator Router Address', errors);
    position = originatorResult.position;

    return {
        position,
        fields: {
            sourceLength: sourceResult.length,
            sourceAddress: sourceResult.ip,
            groupLength: groupResult.length,
            groupAddress: groupResult.ip,
            originatorLength: originatorResult.length,
            originatorRouterIp: originatorResult.ip
        }
    };
}

function addEvpnTrailingByteError(buffer, position, routeName, errors) {
    if (position !== buffer.length) {
        errors.push(`EVPN ${routeName} route has trailing bytes`);
    }
}

function parseEvpnIpByLength(buffer, position, bitLength, fieldName, errors) {
    if (bitLength === 0) {
        return {
            ip: null,
            position
        };
    }

    if (bitLength === BgpConst.IP_HOST_LEN) {
        const parsed = readEvpnBytes(buffer, position, BgpConst.IP_HOST_BYTE_LEN, fieldName, errors);
        return {
            ip: ipv4BufferToString(parsed.value, BgpConst.IP_HOST_LEN),
            position: parsed.position
        };
    }

    if (bitLength === BgpConst.IPV6_HOST_LEN) {
        const parsed = readEvpnBytes(buffer, position, BgpConst.IPV6_HOST_BYTE_LEN, fieldName, errors);
        return {
            ip: ipv6BufferToString(parsed.value, BgpConst.IPV6_HOST_LEN),
            position: parsed.position
        };
    }

    errors.push(`EVPN ${fieldName} length is unsupported: ${bitLength}`);
    const byteLength = Math.ceil(bitLength / 8);
    const parsed = readEvpnBytes(buffer, position, byteLength, fieldName, errors);
    return {
        ip: `0x${parsed.value.toString('hex')}`,
        position: parsed.position
    };
}

function parseEvpnIpPrefix(buffer, position, prefixLength, isIpv6, fieldName, errors) {
    const byteLength = isIpv6 ? BgpConst.IPV6_HOST_BYTE_LEN : BgpConst.IP_HOST_BYTE_LEN;
    const maxLength = isIpv6 ? BgpConst.IPV6_HOST_LEN : BgpConst.IP_HOST_LEN;

    if (prefixLength > maxLength) {
        errors.push(`EVPN ${fieldName} length ${prefixLength} exceeds ${maxLength}`);
    }

    const parsed = readEvpnBytes(buffer, position, byteLength, fieldName, errors);
    return {
        prefix: isIpv6
            ? ipv6BufferToString(parsed.value, prefixLength)
            : ipv4BufferToString(parsed.value, prefixLength),
        position: parsed.position
    };
}

function buildEvpnRoute(routeType, routeLength, routeValue, parsed) {
    const rdRaw =
        parsed.rdRaw ||
        (parsed.rd && routeType !== EVPN.LEAF_AD && routeValue.length >= BgpConst.BGP_RD_LEN
            ? `raw:${routeValue.subarray(0, BgpConst.BGP_RD_LEN).toString('hex')}`
            : null);
    return {
        prefix: parsed.prefix ?? formatEvpnPrefix({ routeType, rd: parsed.rd, ...parsed.fields }),
        rd: parsed.rd || null,
        rdRaw,
        length: parsed.length,
        nlriLength: routeLength,
        routeType,
        routeTypeName: EVPN_ROUTE_TYPE_NAMES[routeType] || `Unknown (${routeType})`,
        rawNlri: routeValue.toString('hex'),
        valid: parsed.errors.length === 0,
        errors: parsed.errors,
        ...parsed.fields
    };
}

function parseEvpnEthernetAutoDiscoveryRoute(routeType, routeLength, routeValue) {
    const errors = [];
    if (routeLength !== AUTO_DISCOVERY_BYTES) {
        errors.push(`EVPN Ethernet A-D route length must be 25 octets: ${routeLength}`);
    }

    let position = 0;
    const rdResult = readEvpnRd(routeValue, position, errors);
    position = rdResult.position;
    const esiResult = readEvpnBytes(routeValue, position, EVPN_ESI_BYTES, 'ESI', errors);
    position = esiResult.position;
    const tagResult = readEvpnUint32(routeValue, position, 'Ethernet Tag ID', errors);
    position = tagResult.position;
    const labelResult = readEvpnLabel(routeValue, position, 'MPLS Label', errors);

    const rd = rdResult.rd;
    const esi = formatColonHex(esiResult.value);
    const ethernetTagId = tagResult.value;
    const labels = labelResult.label ? [labelResult.label] : [];

    return buildEvpnRoute(routeType, routeLength, routeValue, {
        rd,
        length: routeLength,
        errors,
        fields: {
            esi,
            ethernetTagId,
            labels
        }
    });
}

function parseEvpnMacIpAdvertisementRoute(routeType, routeLength, routeValue) {
    const errors = [];
    let position = 0;
    const rdResult = readEvpnRd(routeValue, position, errors);
    position = rdResult.position;
    const esiResult = readEvpnBytes(routeValue, position, EVPN_ESI_BYTES, 'ESI', errors);
    position = esiResult.position;
    const tagResult = readEvpnUint32(routeValue, position, 'Ethernet Tag ID', errors);
    position = tagResult.position;

    const macLength = position < routeValue.length ? routeValue[position] : 0;
    position += 1;
    if (macLength !== MAC_BITS) {
        errors.push(`EVPN MAC/IP Advertisement MAC length is unsupported: ${macLength}`);
    }
    const macResult = readEvpnBytes(routeValue, position, Math.ceil(macLength / OCTET_BITS), 'MAC Address', errors);
    position = macResult.position;

    const ipLength = position < routeValue.length ? routeValue[position] : 0;
    position += 1;
    const ipBytes =
        ipLength === 0
            ? 0
            : ipLength === BgpConst.IP_HOST_LEN
              ? BgpConst.IP_HOST_BYTE_LEN
              : ipLength === BgpConst.IPV6_HOST_LEN
                ? BgpConst.IPV6_HOST_BYTE_LEN
                : null;
    if (ipBytes !== null) {
        const expectedLength =
            BgpConst.BGP_RD_LEN +
            EVPN_ESI_BYTES +
            ETHERNET_TAG_BYTES +
            ADDRESS_LENGTH_BYTES +
            MAC_BYTES +
            ADDRESS_LENGTH_BYTES +
            ipBytes +
            MPLS_ENTRY_BYTES;
        if (routeLength !== expectedLength && routeLength !== expectedLength + MPLS_ENTRY_BYTES) {
            errors.push(`EVPN MAC/IP Advertisement route length is inconsistent: ${routeLength}`);
        }
    }
    const ipResult = parseEvpnIpByLength(routeValue, position, ipLength, 'IP Address', errors);
    position = ipResult.position;

    const labelResult = readEvpnLabel(routeValue, position, 'MPLS Label 1', errors);
    position = labelResult.position;
    const labels = labelResult.label ? [labelResult.label] : [];
    if (position + MPLS_ENTRY_BYTES <= routeValue.length) {
        const label2Result = readEvpnLabel(routeValue, position, 'MPLS Label 2', errors);
        position = label2Result.position;
        if (label2Result.label) {
            labels.push(label2Result.label);
        }
    }
    if (position !== routeValue.length) {
        errors.push('EVPN MAC/IP Advertisement route has trailing bytes');
    }

    const rd = rdResult.rd;
    const esi = formatColonHex(esiResult.value);
    const ethernetTagId = tagResult.value;
    const macAddress = formatMacAddress(macResult.value);

    return buildEvpnRoute(routeType, routeLength, routeValue, {
        rd,
        length: routeLength,
        errors,
        fields: {
            esi,
            ethernetTagId,
            macLength,
            macAddress,
            ipLength,
            ipAddress: ipResult.ip,
            labels
        }
    });
}

function parseEvpnInclusiveMulticastRoute(routeType, routeLength, routeValue) {
    const errors = [];
    let position = 0;
    const rdResult = readEvpnRd(routeValue, position, errors);
    position = rdResult.position;
    const tagResult = readEvpnUint32(routeValue, position, 'Ethernet Tag ID', errors);
    position = tagResult.position;
    const ipLength = position < routeValue.length ? routeValue[position] : 0;
    position += 1;
    if (ipLength === BgpConst.IP_HOST_LEN && routeLength !== MULTICAST_BASE_BYTES + BgpConst.IP_HOST_BYTE_LEN) {
        errors.push(`EVPN Inclusive Multicast IPv4 route length must be 17 octets: ${routeLength}`);
    }
    if (ipLength === BgpConst.IPV6_HOST_LEN && routeLength !== MULTICAST_BASE_BYTES + BgpConst.IPV6_HOST_BYTE_LEN) {
        errors.push(`EVPN Inclusive Multicast IPv6 route length must be 29 octets: ${routeLength}`);
    }
    const originResult = parseEvpnIpByLength(routeValue, position, ipLength, 'Originating Router IP', errors);
    position = originResult.position;
    if (position !== routeValue.length) {
        errors.push('EVPN Inclusive Multicast route has trailing bytes');
    }

    const rd = rdResult.rd;
    const ethernetTagId = tagResult.value;

    return buildEvpnRoute(routeType, routeLength, routeValue, {
        rd,
        length: routeLength,
        errors,
        fields: {
            ethernetTagId,
            ipLength,
            originatingRouterIp: originResult.ip
        }
    });
}

function parseEvpnEthernetSegmentRoute(routeType, routeLength, routeValue) {
    const errors = [];
    let position = 0;
    const rdResult = readEvpnRd(routeValue, position, errors);
    position = rdResult.position;
    const esiResult = readEvpnBytes(routeValue, position, EVPN_ESI_BYTES, 'ESI', errors);
    position = esiResult.position;
    const ipLength = position < routeValue.length ? routeValue[position] : 0;
    position += 1;
    if (ipLength === BgpConst.IP_HOST_LEN && routeLength !== SEGMENT_BASE_BYTES + BgpConst.IP_HOST_BYTE_LEN) {
        errors.push(`EVPN Ethernet Segment IPv4 route length must be 23 octets: ${routeLength}`);
    }
    if (ipLength === BgpConst.IPV6_HOST_LEN && routeLength !== SEGMENT_BASE_BYTES + BgpConst.IPV6_HOST_BYTE_LEN) {
        errors.push(`EVPN Ethernet Segment IPv6 route length must be 35 octets: ${routeLength}`);
    }
    const originResult = parseEvpnIpByLength(routeValue, position, ipLength, 'Originating Router IP', errors);
    position = originResult.position;
    if (position !== routeValue.length) {
        errors.push('EVPN Ethernet Segment route has trailing bytes');
    }

    const rd = rdResult.rd;
    const esi = formatColonHex(esiResult.value);

    return buildEvpnRoute(routeType, routeLength, routeValue, {
        rd,
        length: routeLength,
        errors,
        fields: {
            esi,
            ipLength,
            originatingRouterIp: originResult.ip
        }
    });
}

function parseEvpnIpPrefixRoute(routeType, routeLength, routeValue) {
    const errors = [];
    let position = 0;
    const rdResult = readEvpnRd(routeValue, position, errors);
    position = rdResult.position;
    const esiResult = readEvpnBytes(routeValue, position, EVPN_ESI_BYTES, 'ESI', errors);
    position = esiResult.position;
    const tagResult = readEvpnUint32(routeValue, position, 'Ethernet Tag ID', errors);
    position = tagResult.position;
    const prefixLength = position < routeValue.length ? routeValue[position] : 0;
    position += 1;
    const isIpv6 = routeLength >= PREFIX_V6_BYTES || prefixLength > BgpConst.IP_HOST_LEN;
    if (routeLength !== PREFIX_V4_BYTES && routeLength !== PREFIX_V6_BYTES) {
        errors.push(`EVPN IP Prefix route length must be 34 or 58 octets: ${routeLength}`);
    }
    const prefixResult = parseEvpnIpPrefix(routeValue, position, prefixLength, isIpv6, 'IP Prefix', errors);
    position = prefixResult.position;
    const gatewayResult = parseEvpnIpByLength(
        routeValue,
        position,
        isIpv6 ? BgpConst.IPV6_HOST_LEN : BgpConst.IP_HOST_LEN,
        'Gateway IP',
        errors
    );
    position = gatewayResult.position;
    const labelResult = readEvpnLabel(routeValue, position, 'MPLS Label', errors);
    position = labelResult.position;
    if (position !== routeValue.length) {
        errors.push('EVPN IP Prefix route has trailing bytes');
    }

    const rd = rdResult.rd;
    const esi = formatColonHex(esiResult.value);
    const ethernetTagId = tagResult.value;
    const labels = labelResult.label ? [labelResult.label] : [];

    return buildEvpnRoute(routeType, routeLength, routeValue, {
        rd,
        length: prefixLength,
        errors,
        fields: {
            esi,
            ethernetTagId,
            ipPrefix: prefixResult.prefix,
            prefixLength,
            gatewayIp: gatewayResult.ip,
            labels
        }
    });
}

function parseEvpnSelectiveMulticastEthernetTagRoute(routeType, routeLength, routeValue) {
    const errors = [];
    let position = 0;
    const rdResult = readEvpnRd(routeValue, position, errors);
    position = rdResult.position;
    const tagResult = readEvpnUint32(routeValue, position, 'Ethernet Tag ID', errors);
    position = tagResult.position;
    const multicastResult = parseEvpnMulticastSourceGroupOrigin(routeValue, position, errors);
    position = multicastResult.position;
    const flagsResult = readEvpnUint8(routeValue, position, 'Flags', errors);
    position = flagsResult.position;
    addEvpnTrailingByteError(routeValue, position, 'Selective Multicast Ethernet Tag', errors);

    const rd = rdResult.rd;
    const ethernetTagId = tagResult.value;
    const source = multicastResult.fields.sourceAddress || '*';
    const group = multicastResult.fields.groupAddress || '?';
    const originator = multicastResult.fields.originatorRouterIp || '?';
    const prefix = `evpn:smet:${rd || '?'}:tag=${ethernetTagId ?? '?'}:source=${source}:group=${group}:origin=${originator}`;

    return buildEvpnRoute(routeType, routeLength, routeValue, {
        prefix,
        rd,
        length: routeLength,
        errors,
        fields: {
            ethernetTagId,
            ...multicastResult.fields,
            flags: flagsResult.value
        }
    });
}

function parseEvpnMulticastMembershipReportSynchRoute(routeType, routeLength, routeValue) {
    const errors = [];
    let position = 0;
    const rdResult = readEvpnRd(routeValue, position, errors);
    position = rdResult.position;
    const esiResult = readEvpnBytes(routeValue, position, EVPN_ESI_BYTES, 'ESI', errors);
    position = esiResult.position;
    const tagResult = readEvpnUint32(routeValue, position, 'Ethernet Tag ID', errors);
    position = tagResult.position;
    const multicastResult = parseEvpnMulticastSourceGroupOrigin(routeValue, position, errors);
    position = multicastResult.position;
    const flagsResult = readEvpnUint8(routeValue, position, 'Flags', errors);
    position = flagsResult.position;
    addEvpnTrailingByteError(routeValue, position, 'Multicast Membership Report Synch', errors);

    const rd = rdResult.rd;
    const esi = formatColonHex(esiResult.value);
    const ethernetTagId = tagResult.value;
    const source = multicastResult.fields.sourceAddress || '*';
    const group = multicastResult.fields.groupAddress || '?';
    const originator = multicastResult.fields.originatorRouterIp || '?';
    const prefix = `evpn:membership-sync:${rd || '?'}:esi=${esi || '?'}:tag=${ethernetTagId ?? '?'}:source=${source}:group=${group}:origin=${originator}`;

    return buildEvpnRoute(routeType, routeLength, routeValue, {
        prefix,
        rd,
        length: routeLength,
        errors,
        fields: {
            esi,
            ethernetTagId,
            ...multicastResult.fields,
            flags: flagsResult.value
        }
    });
}

function parseEvpnMulticastLeaveSynchRoute(routeType, routeLength, routeValue) {
    const errors = [];
    let position = 0;
    const rdResult = readEvpnRd(routeValue, position, errors);
    position = rdResult.position;
    const esiResult = readEvpnBytes(routeValue, position, EVPN_ESI_BYTES, 'ESI', errors);
    position = esiResult.position;
    const tagResult = readEvpnUint32(routeValue, position, 'Ethernet Tag ID', errors);
    position = tagResult.position;
    const multicastResult = parseEvpnMulticastSourceGroupOrigin(routeValue, position, errors);
    position = multicastResult.position;
    const reservedResult = readEvpnUint32(routeValue, position, 'Reserved', errors);
    position = reservedResult.position;
    const maximumResponseTimeResult = readEvpnUint8(routeValue, position, 'Maximum Response Time', errors);
    position = maximumResponseTimeResult.position;
    const flagsResult = readEvpnUint8(routeValue, position, 'Flags', errors);
    position = flagsResult.position;
    addEvpnTrailingByteError(routeValue, position, 'Multicast Leave Synch', errors);

    const rd = rdResult.rd;
    const esi = formatColonHex(esiResult.value);
    const ethernetTagId = tagResult.value;
    const source = multicastResult.fields.sourceAddress || '*';
    const group = multicastResult.fields.groupAddress || '?';
    const originator = multicastResult.fields.originatorRouterIp || '?';
    const prefix = `evpn:leave-sync:${rd || '?'}:esi=${esi || '?'}:tag=${ethernetTagId ?? '?'}:source=${source}:group=${group}:origin=${originator}`;

    return buildEvpnRoute(routeType, routeLength, routeValue, {
        prefix,
        rd,
        length: routeLength,
        errors,
        fields: {
            esi,
            ethernetTagId,
            ...multicastResult.fields,
            reserved: reservedResult.value,
            maximumResponseTime: maximumResponseTimeResult.value,
            flags: flagsResult.value
        }
    });
}

function parseEvpnPerRegionIPmsiAdRoute(routeType, routeLength, routeValue) {
    const errors = [];
    if (routeLength !== PER_REGION_BYTES) {
        errors.push(`EVPN Per-Region I-PMSI A-D route length must be 20 octets: ${routeLength}`);
    }

    let position = 0;
    const rdResult = readEvpnRd(routeValue, position, errors);
    position = rdResult.position;
    const tagResult = readEvpnUint32(routeValue, position, 'Ethernet Tag ID', errors);
    position = tagResult.position;
    const regionResult = readEvpnBytes(routeValue, position, REGION_ID_BYTES, 'Region ID', errors);
    position = regionResult.position;
    addEvpnTrailingByteError(routeValue, position, 'Per-Region I-PMSI A-D', errors);

    const rd = rdResult.rd;
    const ethernetTagId = tagResult.value;
    const regionId = formatColonHex(regionResult.value);
    const prefix = `evpn:per-region-ipmsi:${rd || '?'}:tag=${ethernetTagId ?? '?'}:region=${regionId || '?'}`;

    return buildEvpnRoute(routeType, routeLength, routeValue, {
        prefix,
        rd,
        length: routeLength,
        errors,
        fields: {
            ethernetTagId,
            regionId,
            regionIdHex: regionResult.value.toString('hex')
        }
    });
}

function parseEvpnSPmsiAdRoute(routeType, routeLength, routeValue) {
    const errors = [];
    let position = 0;
    const rdResult = readEvpnRd(routeValue, position, errors);
    position = rdResult.position;
    const tagResult = readEvpnUint32(routeValue, position, 'Ethernet Tag ID', errors);
    position = tagResult.position;
    const multicastResult = parseEvpnMulticastSourceGroupOrigin(routeValue, position, errors);
    position = multicastResult.position;
    addEvpnTrailingByteError(routeValue, position, 'S-PMSI A-D', errors);

    const rd = rdResult.rd;
    const ethernetTagId = tagResult.value;
    const source = multicastResult.fields.sourceAddress || '*';
    const group = multicastResult.fields.groupAddress || '?';
    const originator = multicastResult.fields.originatorRouterIp || '?';
    const prefix = `evpn:spmsi:${rd || '?'}:tag=${ethernetTagId ?? '?'}:source=${source}:group=${group}:origin=${originator}`;

    return buildEvpnRoute(routeType, routeLength, routeValue, {
        prefix,
        rd,
        length: routeLength,
        errors,
        fields: {
            ethernetTagId,
            ...multicastResult.fields
        }
    });
}

function findEvpnLeafAdOriginator(routeValue) {
    const candidates = [
        { bitLength: BgpConst.IP_HOST_LEN, byteLength: BgpConst.IP_HOST_BYTE_LEN },
        { bitLength: BgpConst.IPV6_HOST_LEN, byteLength: BgpConst.IPV6_HOST_BYTE_LEN }
    ]
        .map(candidate => {
            const lengthPosition = routeValue.length - candidate.byteLength - 1;
            if (lengthPosition < 0 || routeValue[lengthPosition] !== candidate.bitLength) {
                return null;
            }

            const routeKey = routeValue.subarray(0, lengthPosition);
            return {
                ...candidate,
                lengthPosition,
                routeKeyLooksLikeEvpnNlri: routeKey.length >= 2 && routeKey[1] + 2 === routeKey.length
            };
        })
        .filter(Boolean);

    if (candidates.length === 0) {
        return null;
    }

    candidates.sort((a, b) => {
        const evpnScore = Number(b.routeKeyLooksLikeEvpnNlri) - Number(a.routeKeyLooksLikeEvpnNlri);
        if (evpnScore !== 0) {
            return evpnScore;
        }
        return a.byteLength - b.byteLength;
    });

    return candidates[0];
}

function buildEvpnLeafAdRouteKeyFields(routeKey, errors) {
    const fields = {
        routeKeyHex: routeKey.toString('hex')
    };

    if (routeKey.length < 2) {
        return fields;
    }

    const routeKeyRouteType = routeKey[0];
    const routeKeyRouteLength = routeKey[1];
    fields.routeKeyRouteType = routeKeyRouteType;
    fields.routeKeyRouteTypeName = EVPN_ROUTE_TYPE_NAMES[routeKeyRouteType] || `Unknown (${routeKeyRouteType})`;
    fields.routeKeyRouteLength = routeKeyRouteLength;

    if (routeKeyRouteLength + 2 !== routeKey.length) {
        errors.push(`EVPN Leaf A-D route key length is inconsistent: ${routeKeyRouteLength}`);
        return fields;
    }

    if (routeKeyRouteType !== EVPN.LEAF_AD) {
        const keyRoute = parseEvpnNlri(routeKey, 0).route;
        fields.routeKeyPrefix = keyRoute.prefix;
        fields.routeKeyRoute = {
            prefix: keyRoute.prefix,
            rd: keyRoute.rd,
            rdRaw: keyRoute.rdRaw,
            routeType: keyRoute.routeType,
            routeTypeName: keyRoute.routeTypeName,
            length: keyRoute.length,
            valid: keyRoute.valid !== false,
            errors: keyRoute.errors || []
        };
    }

    return fields;
}

function parseEvpnLeafAdRoute(routeType, routeLength, routeValue) {
    const errors = [];
    const originator = findEvpnLeafAdOriginator(routeValue);
    let routeKey = routeValue;
    let originatorLength = null;
    let originatorRouterIp = null;
    let position = routeValue.length;

    if (originator) {
        routeKey = routeValue.subarray(0, originator.lengthPosition);
        originatorLength = originator.bitLength;
        const originatorResult = parseEvpnIpByLength(
            routeValue,
            originator.lengthPosition + 1,
            originator.bitLength,
            'Originator Router Address',
            errors
        );
        originatorRouterIp = originatorResult.ip;
        position = originatorResult.position;
    } else {
        errors.push('EVPN Leaf A-D originator address length is unsupported or truncated');
    }

    addEvpnTrailingByteError(routeValue, position, 'Leaf A-D', errors);
    const routeKeyFields = buildEvpnLeafAdRouteKeyFields(routeKey, errors);
    const rd = routeKeyFields.routeKeyRoute?.rd || null;
    const rdRaw = routeKeyFields.routeKeyRoute?.rdRaw || null;
    const keyText = routeKeyFields.routeKeyPrefix || routeKeyFields.routeKeyHex || '?';
    const prefix = `evpn:leaf-ad:key=${keyText}:origin=${originatorRouterIp || '?'}`;

    return buildEvpnRoute(routeType, routeLength, routeValue, {
        prefix,
        rd,
        rdRaw,
        length: routeLength,
        errors,
        fields: {
            routeKeyLength: routeKey.length,
            ...routeKeyFields,
            originatorLength,
            originatorRouterIp
        }
    });
}

function parseEvpnNlri(buffer, position) {
    const routeType = buffer[position];
    position += 1;
    const routeLength = buffer[position];
    position += 1;
    const routeEnd = Math.min(position + routeLength, buffer.length);
    const routeValue = buffer.subarray(position, routeEnd);
    position = routeEnd;

    switch (routeType) {
        case EVPN.AUTO_DISCOVERY:
            return {
                position,
                route: parseEvpnEthernetAutoDiscoveryRoute(routeType, routeLength, routeValue)
            };
        case EVPN.MAC_IP:
            return {
                position,
                route: parseEvpnMacIpAdvertisementRoute(routeType, routeLength, routeValue)
            };
        case EVPN.INCLUSIVE_MULTICAST:
            return {
                position,
                route: parseEvpnInclusiveMulticastRoute(routeType, routeLength, routeValue)
            };
        case EVPN.ETHERNET_SEGMENT:
            return {
                position,
                route: parseEvpnEthernetSegmentRoute(routeType, routeLength, routeValue)
            };
        case EVPN.IP_PREFIX:
            return {
                position,
                route: parseEvpnIpPrefixRoute(routeType, routeLength, routeValue)
            };
        case EVPN.SELECTIVE_MULTICAST:
            return {
                position,
                route: parseEvpnSelectiveMulticastEthernetTagRoute(routeType, routeLength, routeValue)
            };
        case EVPN.MEMBERSHIP_REPORT:
            return {
                position,
                route: parseEvpnMulticastMembershipReportSynchRoute(routeType, routeLength, routeValue)
            };
        case EVPN.LEAVE_SYNC:
            return {
                position,
                route: parseEvpnMulticastLeaveSynchRoute(routeType, routeLength, routeValue)
            };
        case EVPN.PER_REGION_I_PMSI_AD:
            return {
                position,
                route: parseEvpnPerRegionIPmsiAdRoute(routeType, routeLength, routeValue)
            };
        case EVPN.S_PMSI_AD:
            return {
                position,
                route: parseEvpnSPmsiAdRoute(routeType, routeLength, routeValue)
            };
        case EVPN.LEAF_AD:
            return {
                position,
                route: parseEvpnLeafAdRoute(routeType, routeLength, routeValue)
            };
    }

    return {
        position,
        route: {
            prefix: routeValue.toString('hex'),
            rd: null,
            length: routeLength,
            nlriLength: routeLength,
            routeType,
            routeTypeName: EVPN_ROUTE_TYPE_NAMES[routeType] || `Unknown (${routeType})`,
            rawNlri: routeValue.toString('hex')
        }
    };
}

module.exports = {
    parseEvpnNlri,
    parseEvpnNextHop,
    buildEvpnLabel,
    annotateEvpnLabel,
    buildBgpTunnelEncapsulation,
    EXT_COMMUNITY_TYPE_TRANSITIVE_OPAQUE,
    EXT_COMMUNITY_TYPE_NON_TRANSITIVE_OPAQUE,
    EXT_COMMUNITY_SUB_TYPE_ENCAPSULATION,
    BGP_TUNNEL_TYPE,
    getBgpTunnelTypeName,
    getPmsiTunnelTypeName,
    getBgpPrefixSidTlvTypeName,
    getSrv6ServiceSubTlvTypeName,
    getSrv6ServiceDataSubSubTlvTypeName,
    getSrv6EndpointBehaviorName
};
