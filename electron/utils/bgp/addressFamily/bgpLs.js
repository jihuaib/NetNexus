const { MULTI_TOPOLOGY_ID_MASK } = require('../bgpWire');
const { NLRI, PROTOCOL, TLV } = require('../../../../shared/bgpLinkState.json');
const { formatBgpLsPrefix, routeTypes: BGP_LS_NLRI_TYPE_NAMES } = require('../../../../shared/bgpLsPrefix');
const BgpConst = require('../../../const/bgpConst');
const { ipv4BufferToString, ipv6BufferToString } = require('../../ipUtils');
const { rdBufferToString } = require('../bgpEncoding');
const { parsePolicyDescriptor } = require('../bgpLsPolicy');
const { formatIpAddressList } = require('./common');

const BGP_LS_EXTRA_NLRI_FIELDS = [
    'prefix',
    'rawNlri',
    'vpn',
    'rdRaw',
    'protocolId',
    'protocol',
    'identifier',
    'lsSid',
    'mtId',
    'descriptors',
    'nlriLength',
    'length'
];

function parseBgpLsNextHop(buffer, position, nextHopLength, vpn) {
    // RFC 9552 §5.5 prepends a zero RD for SAFI 72. Keep accepting older captures
    // with just the IPv4/IPv6 address, including a global + link-local pair.
    if (vpn && [12, 24, 40].includes(nextHopLength)) {
        position += BgpConst.BGP_RD_LEN;
        nextHopLength -= BgpConst.BGP_RD_LEN;
    }
    return formatIpAddressList(buffer, position, nextHopLength);
}

const BGP_LS_PROTOCOL_NAMES = {
    [PROTOCOL.ISIS_L1]: 'IS-IS L1',
    [PROTOCOL.ISIS_L2]: 'IS-IS L2',
    [PROTOCOL.OSPF_V2]: 'OSPFv2',
    [PROTOCOL.DIRECT]: 'Direct',
    [PROTOCOL.STATIC]: 'Static',
    [PROTOCOL.OSPF_V3]: 'OSPFv3',
    [PROTOCOL.BGP]: 'BGP',
    [PROTOCOL.SEGMENT_ROUTING]: 'Segment Routing'
};

const BGP_LS_TLV_NAMES = {
    [TLV.LOCAL_NODE]: 'Local Node Descriptors',
    [TLV.REMOTE_NODE]: 'Remote Node Descriptors',
    [TLV.LINK_IDS]: 'Link Local/Remote IDs',
    [TLV.IPV4_INTERFACE]: 'IPv4 Interface Address',
    [TLV.IPV4_NEIGHBOR]: 'IPv4 Neighbor Address',
    [TLV.IPV6_INTERFACE]: 'IPv6 Interface Address',
    [TLV.IPV6_NEIGHBOR]: 'IPv6 Neighbor Address',
    [TLV.MULTI_TOPOLOGY]: 'Multi-Topology ID',
    [TLV.OSPF_ROUTE_TYPE]: 'OSPF Route Type',
    [TLV.IP_REACHABILITY]: 'IP Reachability',
    [TLV.AUTONOMOUS_SYSTEM]: 'Autonomous System',
    [TLV.BGP_LS_ID]: 'BGP-LS Identifier',
    [TLV.OSPF_AREA_ID]: 'OSPF Area ID',
    [TLV.IGP_ROUTER_ID]: 'IGP Router ID',
    [TLV.BGP_ROUTER_ID]: 'BGP Router-ID',
    [TLV.MEMBER_AS]: 'Member-AS Number',
    [TLV.SRV6_SID_INFO]: 'SRv6 SID Information',
    [TLV.SR_POLICY]: 'SR Policy Candidate Path Descriptor',
    [TLV.IPV4_ROUTER_ID]: 'IPv4 Router-ID',
    [TLV.IPV6_ROUTER_ID]: 'IPv6 Router-ID'
};

function parseBgpLsIpReachability(buffer, nlriType) {
    const errors = [];
    if (buffer.length < 1) {
        return {
            prefix: '',
            length: 0,
            formatted: 'truncated',
            errors: ['BGP-LS IP Reachability TLV is truncated']
        };
    }

    const prefixLength = buffer[0];
    const prefixBytes = Math.ceil(prefixLength / 8);
    const maxPrefixLength = nlriType === NLRI.IPV6_PREFIX ? BgpConst.IPV6_HOST_LEN : BgpConst.IP_HOST_LEN;
    if (prefixLength > maxPrefixLength) {
        errors.push(`BGP-LS IP Reachability prefix length ${prefixLength} exceeds ${maxPrefixLength}`);
    }
    if (1 + prefixBytes > buffer.length) {
        errors.push('BGP-LS IP Reachability prefix is truncated');
    }
    const prefixBuffer = buffer.subarray(1, 1 + prefixBytes);
    const isIpv6Prefix = nlriType === NLRI.IPV6_PREFIX;
    const prefix = isIpv6Prefix
        ? ipv6BufferToString(prefixBuffer, prefixLength)
        : ipv4BufferToString(prefixBuffer, prefixLength);

    return {
        prefix,
        length: prefixLength,
        formatted: `${prefix}/${prefixLength}`,
        errors
    };
}

function formatBgpLsTlvValue(type, valueBuffer, nlriType) {
    if ([TLV.AUTONOMOUS_SYSTEM, TLV.BGP_LS_ID, TLV.MEMBER_AS].includes(type) && valueBuffer.length >= 4) {
        return valueBuffer.readUInt32BE(0).toString();
    }

    if ([TLV.OSPF_AREA_ID, TLV.BGP_ROUTER_ID, TLV.IPV4_ROUTER_ID].includes(type) && valueBuffer.length >= 4) {
        return ipv4BufferToString(valueBuffer.subarray(0, 4), BgpConst.IP_HOST_LEN);
    }

    if (type === TLV.IGP_ROUTER_ID) {
        if (valueBuffer.length === 4) {
            return ipv4BufferToString(valueBuffer, BgpConst.IP_HOST_LEN);
        }
        return valueBuffer.toString('hex');
    }

    if (type === TLV.LINK_IDS && valueBuffer.length >= 8) {
        return `${valueBuffer.readUInt32BE(0)}->${valueBuffer.readUInt32BE(4)}`;
    }

    if ((type === TLV.IPV4_INTERFACE || type === TLV.IPV4_NEIGHBOR) && valueBuffer.length >= 4) {
        return ipv4BufferToString(valueBuffer.subarray(0, 4), BgpConst.IP_HOST_LEN);
    }

    if (
        [TLV.IPV6_INTERFACE, TLV.IPV6_NEIGHBOR, TLV.SRV6_SID_INFO, TLV.IPV6_ROUTER_ID].includes(type) &&
        valueBuffer.length === 16
    ) {
        return ipv6BufferToString(valueBuffer.subarray(0, 16), BgpConst.IPV6_HOST_LEN);
    }

    if (type === TLV.MULTI_TOPOLOGY && valueBuffer.length >= 2) {
        return (valueBuffer.readUInt16BE(0) & MULTI_TOPOLOGY_ID_MASK).toString();
    }

    if (type === TLV.OSPF_ROUTE_TYPE && valueBuffer.length >= 1) {
        return valueBuffer[0].toString();
    }

    if (type === TLV.IP_REACHABILITY) {
        const reachability = parseBgpLsIpReachability(valueBuffer, nlriType);
        return reachability ? reachability.formatted : valueBuffer.toString('hex');
    }

    return valueBuffer.toString('hex');
}

function compareBuffers(left, right) {
    const maxLength = Math.min(left.length, right.length);
    for (let i = 0; i < maxLength; i++) {
        if (left[i] !== right[i]) {
            return left[i] - right[i];
        }
    }

    return left.length - right.length;
}

function compareBgpLsTlvOrder(previous, current) {
    if (!previous) {
        return 0;
    }

    if (previous.type !== current.type) {
        return previous.type - current.type;
    }

    if (previous.length !== current.length) {
        return previous.length - current.length;
    }

    return compareBuffers(previous.valueBuffer, current.valueBuffer);
}

function validateBgpLsTlvValue(type, valueBuffer, nlriType) {
    if ([TLV.BGP_ROUTER_ID, TLV.MEMBER_AS, TLV.IPV4_ROUTER_ID].includes(type) && valueBuffer.length !== 4)
        return [`BGP-LS ${BGP_LS_TLV_NAMES[type]} must contain 4 octets`];
    if (type === TLV.IPV6_ROUTER_ID && valueBuffer.length !== 16)
        return ['BGP-LS IPv6 Router-ID must contain 16 octets'];
    if (type !== TLV.IP_REACHABILITY) {
        return [];
    }

    const reachability = parseBgpLsIpReachability(valueBuffer, nlriType);
    return reachability.errors || [];
}

function parseBgpLsTlvs(buffer, nlriType, options = {}) {
    const tlvs = [];
    const errors = [];
    let position = 0;
    let previousOrder = null;
    const seenTypes = new Set();

    while (position + 4 <= buffer.length) {
        const type = buffer.readUInt16BE(position);
        position += 2;
        const length = buffer.readUInt16BE(position);
        position += 2;

        if (options.nodeDescriptor) {
            if (seenTypes.has(type)) {
                errors.push(`BGP-LS Node Descriptor sub-TLV type ${type} appears more than once`);
            }
            seenTypes.add(type);
        }

        if (position + length > buffer.length) {
            errors.push(`BGP-LS TLV type ${type} length exceeds remaining NLRI`);
        }

        const valueEnd = Math.min(position + length, buffer.length);
        const valueBuffer = buffer.subarray(position, valueEnd);
        position = valueEnd;

        const currentOrder = { type, length, valueBuffer };
        if (compareBgpLsTlvOrder(previousOrder, currentOrder) > 0) {
            errors.push(`BGP-LS TLV type ${type} is not in canonical order`);
        }
        previousOrder = currentOrder;

        errors.push(...validateBgpLsTlvValue(type, valueBuffer, nlriType));

        const childResult =
            !options.nodeDescriptor && (type === TLV.LOCAL_NODE || type === TLV.REMOTE_NODE)
                ? parseBgpLsTlvs(valueBuffer, nlriType, { nodeDescriptor: true })
                : null;
        const children = childResult ? childResult.tlvs : [];
        if (childResult) {
            errors.push(...childResult.errors.map(error => `BGP-LS TLV ${type}: ${error}`));
        }
        const tlv = {
            type,
            typeName: BGP_LS_TLV_NAMES[type] || `Unknown (${type})`,
            length
        };
        if (type === TLV.SR_POLICY) {
            const { display, errors: descriptorErrors, ...fields } = parsePolicyDescriptor(valueBuffer);
            errors.push(...descriptorErrors);
            Object.assign(tlv, fields, { value: display });
        } else tlv.value = formatBgpLsTlvValue(type, valueBuffer, nlriType);
        if (children.length > 0) {
            tlv.children = children;
        }
        tlvs.push(tlv);
    }

    if (position !== buffer.length) {
        errors.push('BGP-LS TLV trailer is shorter than a TLV header');
    }

    return { tlvs, errors };
}

function findBgpLsTlv(tlvs, type) {
    for (const tlv of tlvs) {
        if (tlv.type === type) {
            return tlv;
        }
        if (tlv.children) {
            const childMatch = findBgpLsTlv(tlv.children, type);
            if (childMatch) {
                return childMatch;
            }
        }
    }
    return null;
}

function parseBgpLsNlri(buffer, position, hasRd = false) {
    const errors = [];
    const warnings = [];
    if (position + 4 > buffer.length) {
        return {
            position: buffer.length,
            route: {
                prefix: 'bgp-ls:truncated',
                rd: null,
                length: 0,
                valid: false,
                errors: ['BGP-LS NLRI header is truncated'],
                warnings,
                rawNlri: buffer.subarray(position).toString('hex')
            }
        };
    }

    const nlriType = buffer.readUInt16BE(position);
    position += 2;
    const nlriLength = buffer.readUInt16BE(position);
    position += 2;

    if (position + nlriLength > buffer.length) {
        errors.push('BGP-LS Total NLRI Length exceeds remaining buffer');
    }

    const nlriEnd = Math.min(position + nlriLength, buffer.length);
    const rawNlri = buffer.subarray(position, nlriEnd);
    let rd = null;
    let rdRaw = null;
    if (hasRd) {
        if (position + BgpConst.BGP_RD_LEN <= nlriEnd) {
            const rdBuffer = buffer.subarray(position, position + BgpConst.BGP_RD_LEN);
            rd = rdBufferToString(rdBuffer);
            rdRaw = `raw:${rdBuffer.toString('hex')}`;
            position += BgpConst.BGP_RD_LEN;
        } else {
            errors.push('BGP-LS VPN RD is truncated');
            position = nlriEnd;
        }
    }

    if (!BGP_LS_NLRI_TYPE_NAMES[nlriType]) {
        return {
            position: nlriEnd,
            route: {
                prefix: `${hasRd ? 'bgp-ls-vpn' : 'bgp-ls'}:type-${nlriType}:0x${rawNlri.toString('hex')}`,
                rd,
                rdRaw,
                length: nlriLength * 8,
                nlriLength,
                routeType: nlriType,
                descriptors: [],
                rawNlri: rawNlri.toString('hex'),
                vpn: hasRd,
                valid: errors.length === 0,
                errors,
                warnings
            }
        };
    }

    let protocolId = null;
    if (position < nlriEnd) {
        protocolId = buffer[position];
        position += 1;
    } else {
        errors.push('BGP-LS Protocol-ID is truncated');
    }

    let identifier = '';
    if (position + 8 <= nlriEnd) {
        identifier = `0x${buffer.subarray(position, position + 8).toString('hex')}`;
        position += 8;
    } else {
        errors.push('BGP-LS Identifier is truncated');
    }

    const parsedTlvs = parseBgpLsTlvs(buffer.subarray(position, nlriEnd), nlriType);
    const tlvs = parsedTlvs.tlvs;
    errors.push(...parsedTlvs.errors);
    const reachability =
        nlriType === NLRI.IPV4_PREFIX || nlriType === NLRI.IPV6_PREFIX ? findBgpLsTlv(tlvs, TLV.IP_REACHABILITY) : null;
    if ((nlriType === NLRI.IPV4_PREFIX || nlriType === NLRI.IPV6_PREFIX) && !reachability) {
        warnings.push('BGP-LS Prefix NLRI is missing IP Reachability TLV');
    }
    if (nlriType === NLRI.SR_POLICY) {
        if (protocolId !== PROTOCOL.SEGMENT_ROUTING)
            errors.push('SR Policy Candidate Path NLRI requires Protocol-ID 9');
        // RFC 9857 §3: even a PCE reporting for a headend must identify it.
        const localNodes = tlvs.filter(tlv => tlv.type === TLV.LOCAL_NODE);
        if (
            localNodes.length !== 1 ||
            !localNodes[0].children?.some(tlv => tlv.type === TLV.IPV4_ROUTER_ID || tlv.type === TLV.IPV6_ROUTER_ID)
        )
            errors.push('SR Policy Candidate Path requires a Local Node Router-ID (1028 or 1029) in TLV 256');
        if (tlvs.filter(tlv => tlv.type === TLV.SR_POLICY).length !== 1)
            errors.push('SR Policy Candidate Path NLRI requires exactly one Descriptor TLV (554)');
    }
    const mtIds = tlvs.filter(tlv => tlv.type === TLV.MULTI_TOPOLOGY);
    const fields = {};
    if (!errors.length && mtIds.length === 1 && mtIds[0].length === 2) fields.mtId = Number(mtIds[0].value);
    if (nlriType === NLRI.SRV6_SID) {
        // RFC 9514 §6. Only top-level descriptors identify the SID.
        const localNodes = tlvs.filter(tlv => tlv.type === TLV.LOCAL_NODE);
        if (localNodes.length !== 1 || !localNodes[0].children?.length)
            errors.push('SRv6 SID NLRI requires a single Local Node Descriptors TLV');
        if (mtIds.length > 1 || (mtIds.length && mtIds[0].length !== 2))
            errors.push('SRv6 SID NLRI allows one 2-octet Multi-Topology ID TLV');
        const sids = tlvs.filter(tlv => tlv.type === TLV.SRV6_SID_INFO);
        if (sids.length !== 1 || sids[0].length !== 16)
            errors.push('SRv6 SID NLRI requires exactly one 16-octet SRv6 SID Information TLV (518)');
        if (!errors.length) fields.lsSid = sids[0].value;
    }
    const routeLength = reachability
        ? parseInt(reachability.value.split('/').pop(), 10)
        : Math.max(nlriLength - (hasRd ? BgpConst.BGP_RD_LEN : 0), 0) * 8;

    const route = {
        rd,
        rdRaw,
        length: routeLength,
        nlriLength,
        routeType: nlriType,
        protocolId,
        protocol: BGP_LS_PROTOCOL_NAMES[protocolId] || protocolId,
        identifier,
        ...fields,
        descriptors: tlvs,
        rawNlri: rawNlri.toString('hex'),
        vpn: hasRd,
        valid: errors.length === 0,
        errors,
        warnings
    };
    return { position: nlriEnd, route: { ...route, prefix: formatBgpLsPrefix(route) } };
}

module.exports = {
    BGP_LS_EXTRA_NLRI_FIELDS,
    parseBgpLsNlri,
    parseBgpLsNextHop
};
