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
    1: 'IS-IS L1',
    2: 'IS-IS L2',
    3: 'OSPFv2',
    4: 'Direct',
    5: 'Static',
    6: 'OSPFv3',
    7: 'BGP',
    9: 'Segment Routing'
};

const BGP_LS_TLV_NAMES = {
    256: 'Local Node Descriptors',
    257: 'Remote Node Descriptors',
    258: 'Link Local/Remote IDs',
    259: 'IPv4 Interface Address',
    260: 'IPv4 Neighbor Address',
    261: 'IPv6 Interface Address',
    262: 'IPv6 Neighbor Address',
    263: 'Multi-Topology ID',
    264: 'OSPF Route Type',
    265: 'IP Reachability',
    512: 'Autonomous System',
    513: 'BGP-LS Identifier',
    514: 'OSPF Area ID',
    515: 'IGP Router ID',
    516: 'BGP Router-ID',
    517: 'Member-AS Number',
    518: 'SRv6 SID Information',
    554: 'SR Policy Candidate Path Descriptor',
    1028: 'IPv4 Router-ID',
    1029: 'IPv6 Router-ID'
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
    const maxPrefixLength = nlriType === 4 ? BgpConst.IPV6_HOST_LEN : BgpConst.IP_HOST_LEN;
    if (prefixLength > maxPrefixLength) {
        errors.push(`BGP-LS IP Reachability prefix length ${prefixLength} exceeds ${maxPrefixLength}`);
    }
    if (1 + prefixBytes > buffer.length) {
        errors.push('BGP-LS IP Reachability prefix is truncated');
    }
    const prefixBuffer = buffer.subarray(1, 1 + prefixBytes);
    const isIpv6Prefix = nlriType === 4;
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
    if ([512, 513, 517].includes(type) && valueBuffer.length >= 4) {
        return valueBuffer.readUInt32BE(0).toString();
    }

    if ([514, 516, 1028].includes(type) && valueBuffer.length >= 4) {
        return ipv4BufferToString(valueBuffer.subarray(0, 4), BgpConst.IP_HOST_LEN);
    }

    if (type === 515) {
        if (valueBuffer.length === 4) {
            return ipv4BufferToString(valueBuffer, BgpConst.IP_HOST_LEN);
        }
        return valueBuffer.toString('hex');
    }

    if (type === 258 && valueBuffer.length >= 8) {
        return `${valueBuffer.readUInt32BE(0)}->${valueBuffer.readUInt32BE(4)}`;
    }

    if ((type === 259 || type === 260) && valueBuffer.length >= 4) {
        return ipv4BufferToString(valueBuffer.subarray(0, 4), BgpConst.IP_HOST_LEN);
    }

    if ([261, 262, 518, 1029].includes(type) && valueBuffer.length === 16) {
        return ipv6BufferToString(valueBuffer.subarray(0, 16), BgpConst.IPV6_HOST_LEN);
    }

    if (type === 263 && valueBuffer.length >= 2) {
        return (valueBuffer.readUInt16BE(0) & 0x0fff).toString();
    }

    if (type === 264 && valueBuffer.length >= 1) {
        return valueBuffer[0].toString();
    }

    if (type === 265) {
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
    if ([516, 517, 1028].includes(type) && valueBuffer.length !== 4)
        return [`BGP-LS ${BGP_LS_TLV_NAMES[type]} must contain 4 octets`];
    if (type === 1029 && valueBuffer.length !== 16) return ['BGP-LS IPv6 Router-ID must contain 16 octets'];
    if (type !== 265) {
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
            !options.nodeDescriptor && (type === 256 || type === 257)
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
        if (type === 554) {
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
    const reachability = nlriType === 3 || nlriType === 4 ? findBgpLsTlv(tlvs, 265) : null;
    if ((nlriType === 3 || nlriType === 4) && !reachability) {
        warnings.push('BGP-LS Prefix NLRI is missing IP Reachability TLV');
    }
    if (nlriType === 5) {
        if (protocolId !== 9) errors.push('SR Policy Candidate Path NLRI requires Protocol-ID 9');
        // RFC 9857 §3: even a PCE reporting for a headend must identify it.
        const localNodes = tlvs.filter(tlv => tlv.type === 256);
        if (localNodes.length !== 1 || !localNodes[0].children?.some(tlv => tlv.type === 1028 || tlv.type === 1029))
            errors.push('SR Policy Candidate Path requires a Local Node Router-ID (1028 or 1029) in TLV 256');
        if (tlvs.filter(tlv => tlv.type === 554).length !== 1)
            errors.push('SR Policy Candidate Path NLRI requires exactly one Descriptor TLV (554)');
    }
    const mtIds = tlvs.filter(tlv => tlv.type === 263);
    const fields = {};
    if (!errors.length && mtIds.length === 1 && mtIds[0].length === 2) fields.mtId = Number(mtIds[0].value);
    if (nlriType === 6) {
        // RFC 9514 §6. Only top-level descriptors identify the SID.
        const localNodes = tlvs.filter(tlv => tlv.type === 256);
        if (localNodes.length !== 1 || !localNodes[0].children?.length)
            errors.push('SRv6 SID NLRI requires a single Local Node Descriptors TLV');
        if (mtIds.length > 1 || (mtIds.length && mtIds[0].length !== 2))
            errors.push('SRv6 SID NLRI allows one 2-octet Multi-Topology ID TLV');
        const sids = tlvs.filter(tlv => tlv.type === 518);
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
