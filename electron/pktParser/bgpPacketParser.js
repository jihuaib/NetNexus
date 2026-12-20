/**
 * BGP Packet Parser
 *
 * Parses BGP protocol packets from raw buffers and returns structured data
 * and tree visualization.
 * Based on RFC 4271 and other BGP extension RFCs.
 */

const logger = require('../log/logger');

const BgpConst = require('../const/bgpConst');
const { ipv4BufferToString, ipv6BufferToString } = require('../utils/ipUtils');
const {
    formatBgpRoutePrefix,
    getNlriRouteAttributes,
    getIpTypeName,
    getBgpPacketTypeName,
    getBgpOpenCapabilityName,
    getBgpAfiName,
    getBgpSafiName,
    getBgpOpenRoleName,
    getBgpPathAttrTypeName,
    isValidPathAttributeLength,
    getBgpNotificationErrorName,
    getBgpOriginType,
    getBgpAddPathTypeName
} = require('../utils/bgp/bgpUtils');
const { parseAsPath, formatAsPath } = require('../utils/bgp/bgpAsPath');
const { parseBgpLsAttribute } = require('../utils/bgp/bgpLsAttribute');
const { parseStandardCommunity, parseExtendedCommunity } = require('../../shared/bgpCommunityParser');

const { SR_POLICY_TUNNEL_TYPE, parseSrPolicySubTlvs } = require('../utils/bgp/addressFamily/srPolicy');
const bgpAddressFamily = require('../utils/bgp/addressFamily');

const { TLV: LS_TLV } = require('../../shared/bgpLinkState.json');
const { U16_BYTES, U32_BYTES, ETH_MAC_LEN, TLV_HEADER_BYTES } = require('./wireFields');
const {
    OCTET_BITS,
    MPLS_ENTRY_BYTES,
    MPLS_LABEL_SHIFT,
    MPLS_BOTTOM_OF_STACK,
    MARKER_BYTE,
    CAPABILITY_HEADER_BYTES,
    ADD_PATH_TUPLE_BYTES,
    UNREACHABILITY_AGGREGATION,
    PREFIX_SID_TLV,
    SID_INFORMATION_SUB_TLV,
    SID_STRUCTURE_SUB_SUB_TLV
} = require('../utils/bgp/bgpWire');

const BGP_LS_ID_BYTES = 8;
const ISIS_SYSTEM_ID_BYTES = 6;
const END_X_FIXED_BYTES = 6;
const SR_POLICY_FIXED_BYTES = U32_BYTES + U32_BYTES; // distinguisher and color
const LS_POLICY_ORIGIN_BYTES = 4; // protocol origin and reserved bytes
const LS_POLICY_COLOR_AS_BYTES = U32_BYTES + U32_BYTES;
const LS_POLICY_FIXED_BYTES = LS_POLICY_ORIGIN_BYTES + LS_POLICY_COLOR_AS_BYTES + U32_BYTES; // includes discriminator
const SID_FUNCTION_OFFSET = 2;
const SID_ARGUMENT_OFFSET = 3;
const MSD_ENTRY_BYTES = 2;
const PREFIX_SID_HEADER_BYTES = 1 + U16_BYTES;
const SID_FLAGS_OFFSET = 1 + BgpConst.IPV6_HOST_BYTE_LEN;
const SID_BEHAVIOR_OFFSET = SID_FLAGS_OFFSET + 1;
const SID_RESERVED_OFFSET = SID_BEHAVIOR_OFFSET + U16_BYTES;
const SID_INFO_FIXED_BYTES = SID_RESERVED_OFFSET + 1;
const LABEL_INDEX_OFFSET = 1 + U16_BYTES;
const SRGB_RANGE_BYTES = MPLS_ENTRY_BYTES + MPLS_ENTRY_BYTES;
const OPEN_PARAMETER_HEADER_BYTES = 2;
const MP_CAPABILITY_BYTES = 4;
const EXTENDED_NEXT_HOP_TUPLE_BYTES = 6;
const AFI_SAFI_BYTES = U16_BYTES + 1;
const AS_SEGMENT_HEADER_BYTES = 2;
const EXTENDED_COMMUNITY_BYTES = 8;
const COMMUNITY_HEADER_BYTES = 2;
const PMSI_LABEL_OFFSET = 2;
const PMSI_HEADER_BYTES = PMSI_LABEL_OFFSET + MPLS_ENTRY_BYTES;
const ATTRIBUTE_LENGTH_OFFSET = 2;
const ROUTE_REFRESH_BYTES = 4;

function readUint24BE(buffer, position) {
    return (buffer[position] << (OCTET_BITS * U16_BYTES)) | (buffer[position + 1] << OCTET_BITS) | buffer[position + 2];
}

function createTreeNode(name, offset, length, value = '', children = []) {
    return {
        name,
        offset,
        length,
        value,
        children
    };
}

function getBgpFrameLength(buffer, offset = 0, endOffset = buffer.length) {
    if (!Buffer.isBuffer(buffer) || offset < 0 || offset >= endOffset) {
        return {
            validStart: false,
            complete: false
        };
    }

    if (offset + BgpConst.BGP_HEAD_LEN > endOffset) {
        return {
            validStart: false,
            complete: false
        };
    }

    const marker = buffer.subarray(offset, offset + BgpConst.BGP_MARKER_LEN);
    if (!marker.every(byte => byte === MARKER_BYTE)) {
        return {
            validStart: false,
            complete: false
        };
    }

    const length = buffer.readUInt16BE(offset + BgpConst.BGP_MARKER_LEN);
    if (length < BgpConst.BGP_HEAD_LEN || length > BgpConst.BGP_MAX_PKT_SIZE) {
        return {
            validStart: true,
            complete: false,
            error: `Invalid BGP length ${length}`
        };
    }

    return {
        validStart: true,
        complete: offset + length <= endOffset,
        length
    };
}

function addLeafNode(parentNode, name, offset, length, value = '') {
    const node = createTreeNode(name, offset, length, value);
    parentNode.children.push(node);
    return node;
}

function formatHex(buffer, start, end) {
    return buffer.subarray(start, end).toString('hex');
}

function isSimpleIpNlri(afi, safi) {
    return bgpAddressFamily.isSimpleIpNlri(afi, safi);
}

function formatIpPrefix(buffer, offset, prefixLength, afi) {
    const prefixBytes = Math.ceil(prefixLength / OCTET_BITS);
    const prefixBuffer = buffer.subarray(offset, offset + prefixBytes);
    if (afi === BgpConst.BGP_AFI_TYPE.AFI_IPV6) {
        return ipv6BufferToString(prefixBuffer, prefixLength);
    }
    return ipv4BufferToString(prefixBuffer, prefixLength);
}

function formatNextHop(buffer, offset, nextHopLength, afi, safi) {
    return bgpAddressFamily.parseNextHop(buffer, offset, nextHopLength, afi, safi);
}

function addSimpleNlriNodes(parentNode, buffer, offset, endOffset, afi, nodeName = 'NLRI') {
    const nlriNode = createTreeNode(nodeName, offset, endOffset - offset, '', []);
    parentNode.children.push(nlriNode);

    let position = offset;
    let routeIndex = 0;
    const routes = [];
    while (position < endOffset) {
        const prefixLength = buffer[position];
        const prefixBytes = Math.ceil(prefixLength / OCTET_BITS);
        const routeLength = 1 + prefixBytes;
        if (position + routeLength > endOffset) {
            nlriNode.children.push(
                createTreeNode('Malformed Route', position, endOffset - position, 'Prefix length exceeds NLRI data', [])
            );
            break;
        }

        const routeNode = createTreeNode(`Route ${routeIndex + 1}`, position, routeLength, '', []);
        nlriNode.children.push(routeNode);
        addLeafNode(routeNode, 'Prefix Length', position, 1, prefixLength);
        position += 1;

        let prefix = afi === BgpConst.BGP_AFI_TYPE.AFI_IPV6 ? '::' : '0.0.0.0';
        if (prefixBytes > 0) {
            prefix = formatIpPrefix(buffer, position, prefixLength, afi);
            addLeafNode(routeNode, 'Prefix', position, prefixBytes, prefix);
            position += prefixBytes;
        }

        routeNode.value = `${prefix}/${prefixLength}`;
        routes.push(routeNode.value);
        routeIndex += 1;
    }

    nlriNode.value = routes.join(', ');
    return nlriNode;
}

function addRouteFieldIfPresent(routeNode, name, value) {
    if (value === undefined || value === null) {
        return;
    }
    addLeafNode(routeNode, name, routeNode.offset, 0, value);
}

function addBgpLsValue(node, tlv, offset) {
    if (tlv.msds) {
        for (const [index, msd] of tlv.msds.entries()) {
            addLeafNode(
                node,
                `MSD ${msd.type} (${msd.typeName})`,
                offset + index * MSD_ENTRY_BYTES,
                MSD_ENTRY_BYTES,
                msd.value
            );
        }
    } else if (tlv.type === LS_TLV.SR_POLICY && tlv.endpoint) {
        const endpointLength = tlv.endpoint.includes(':') ? BgpConst.IPV6_HOST_BYTE_LEN : BgpConst.IP_HOST_BYTE_LEN;
        const end = offset + LS_POLICY_ORIGIN_BYTES + endpointLength;
        addLeafNode(node, 'Protocol-Origin', offset, 1, tlv.protocolOrigin);
        addLeafNode(node, 'Endpoint', offset + LS_POLICY_ORIGIN_BYTES, endpointLength, tlv.endpoint);
        addLeafNode(node, 'Policy Color', end, U32_BYTES, tlv.color);
        addLeafNode(node, 'Originator ASN', end + U32_BYTES, U32_BYTES, tlv.originatorAs);
        addLeafNode(
            node,
            'Originator Address',
            end + LS_POLICY_COLOR_AS_BYTES,
            tlv.length - LS_POLICY_FIXED_BYTES - endpointLength,
            tlv.originatorAddress
        );
        addLeafNode(node, 'Discriminator', offset + tlv.length - U32_BYTES, U32_BYTES, tlv.discriminator);
    } else if (tlv.type === LS_TLV.SID_STRUCTURE && tlv.sidStructure) {
        const lengths = tlv.sidStructure;
        addLeafNode(node, 'Locator Block Length', offset, 1, lengths.locatorBlockLength);
        addLeafNode(node, 'Locator Node Length', offset + 1, 1, lengths.locatorNodeLength);
        addLeafNode(node, 'Function Length', offset + SID_FUNCTION_OFFSET, 1, lengths.functionLength);
        addLeafNode(node, 'Argument Length', offset + SID_ARGUMENT_OFFSET, 1, lengths.argumentLength);
    } else if (tlv.type === LS_TLV.SRV6_CAPABILITIES && tlv.flags !== undefined) {
        addLeafNode(node, 'Flags', offset, U16_BYTES, tlv.display);
    } else if (tlv.type === LS_TLV.SRV6_LOCATOR && tlv.metric !== undefined) {
        addLeafNode(node, 'Flags', offset, 1, tlv.flags);
        addLeafNode(node, 'Algorithm', offset + 1, 1, tlv.algorithm);
        addLeafNode(node, 'Metric', offset + U32_BYTES, U32_BYTES, tlv.metric);
    } else if (tlv.type === LS_TLV.PEER_NODE_SID && tlv.peerBgpId) {
        addLeafNode(node, 'Flags', offset, 1, tlv.flags);
        addLeafNode(node, 'Weight', offset + 1, 1, tlv.weight);
        addLeafNode(node, 'Peer AS Number', offset + U32_BYTES, U32_BYTES, tlv.peerAs);
        addLeafNode(
            node,
            'Peer BGP Identifier',
            offset + U32_BYTES + U32_BYTES,
            BgpConst.IP_HOST_BYTE_LEN,
            tlv.peerBgpId
        );
    } else if (tlv.endpointBehavior !== undefined) {
        addLeafNode(
            node,
            'Endpoint Behavior',
            offset,
            U16_BYTES,
            `${tlv.endpointBehavior} (${tlv.endpointBehaviorName})`
        );
        addLeafNode(node, 'Flags', offset + U16_BYTES, 1, tlv.flags);
        addLeafNode(node, 'Algorithm', offset + U16_BYTES + 1, 1, tlv.algorithm);
        if (tlv.sid) {
            const neighborLength =
                tlv.type === LS_TLV.ISIS_LAN_END_X
                    ? ISIS_SYSTEM_ID_BYTES
                    : tlv.type === LS_TLV.OSPF_LAN_END_X
                      ? BgpConst.IP_HOST_BYTE_LEN
                      : 0;
            addLeafNode(node, 'Weight', offset + U32_BYTES, 1, tlv.weight);
            if (neighborLength)
                addLeafNode(node, 'Neighbor ID', offset + END_X_FIXED_BYTES, neighborLength, tlv.neighborId);
            addLeafNode(node, 'SID', offset + END_X_FIXED_BYTES + neighborLength, BgpConst.IPV6_HOST_BYTE_LEN, tlv.sid);
        }
    } else addLeafNode(node, 'Value', offset, tlv.length, tlv.display ?? tlv.value);
    if (tlv.subTlvs && Number.isInteger(tlv.subTlvOffset)) addBgpLsTlvs(node, tlv.subTlvs, offset + tlv.subTlvOffset);
}

function addBgpLsTlvs(parent, tlvs, offset) {
    for (const tlv of tlvs) {
        const name = `TLV ${tlv.type} (${tlv.typeName})`;
        const value = tlv.display ?? tlv.value;
        const node = addLeafNode(parent, name, offset, TLV_HEADER_BYTES + tlv.length, tlv.children ? '' : value);
        addLeafNode(node, 'Type', offset, U16_BYTES, tlv.type);
        addLeafNode(node, 'Length', offset + U16_BYTES, U16_BYTES, tlv.length);
        if (tlv.children) addBgpLsTlvs(node, tlv.children, offset + TLV_HEADER_BYTES);
        else {
            addBgpLsValue(node, tlv, offset + TLV_HEADER_BYTES);
            if (tlv.warning) addLeafNode(node, 'Warning', offset + TLV_HEADER_BYTES, tlv.length, tlv.warning);
            if (tlv.error) addLeafNode(node, 'Malformed BGP-LS TLV', offset + TLV_HEADER_BYTES, tlv.length, tlv.error);
        }
        offset += TLV_HEADER_BYTES + tlv.length;
    }
    return offset;
}

function addParsedNlriNodes(parentNode, buffer, offset, endOffset, afi, safi, nodeName, isWithdrawn = false) {
    const nlriNode = createTreeNode(nodeName, offset, endOffset - offset, '', []);
    parentNode.children.push(nlriNode);

    let position = offset;
    let routeIndex = 0;
    const routes = [];
    const nlriBuffer = buffer.subarray(0, endOffset);
    while (position < endOffset) {
        const routeOffset = position;
        let parsed;
        try {
            parsed = bgpAddressFamily.parseNlriEntry(nlriBuffer, position, afi, safi, isWithdrawn);
        } catch (error) {
            nlriNode.children.push(
                createTreeNode(
                    `Malformed Route ${routeIndex + 1}`,
                    routeOffset,
                    endOffset - routeOffset,
                    `Error parsing NLRI: ${error.message}`,
                    []
                )
            );
            break;
        }

        if (!parsed || parsed.position <= position) {
            nlriNode.children.push(
                createTreeNode(
                    'Trailing Data',
                    routeOffset,
                    endOffset - routeOffset,
                    formatHex(buffer, routeOffset, endOffset),
                    []
                )
            );
            break;
        }

        position = Math.min(parsed.position, endOffset);
        const route = parsed.route || {};
        const routeNode = createTreeNode(
            `Route ${routeIndex + 1}`,
            routeOffset,
            position - routeOffset,
            formatBgpRoutePrefix({ afi, safi, nlriDetail: route }),
            []
        );
        nlriNode.children.push(routeNode);

        addRouteFieldIfPresent(routeNode, 'Prefix', routeNode.value);
        addRouteFieldIfPresent(routeNode, 'Length', route.length);
        if (route.distinguisher !== undefined && route.endpoint) {
            addLeafNode(routeNode, 'Distinguisher', routeOffset + 1, U32_BYTES, route.distinguisher);
            addLeafNode(routeNode, 'Color', routeOffset + 1 + U32_BYTES, U32_BYTES, route.color);
            addLeafNode(
                routeNode,
                'Endpoint',
                routeOffset + 1 + SR_POLICY_FIXED_BYTES,
                route.nlriBits / OCTET_BITS - SR_POLICY_FIXED_BYTES,
                route.endpoint
            );
        }
        if (afi === BgpConst.BGP_AFI_TYPE.AFI_BGP_LS && route.valid && route.identifier) {
            let start = routeOffset + TLV_HEADER_BYTES;
            if (route.vpn) {
                addLeafNode(routeNode, 'Route Distinguisher', start, BgpConst.BGP_RD_LEN, route.rd);
                start += BgpConst.BGP_RD_LEN;
            }
            addLeafNode(routeNode, 'Protocol-ID', start, 1, `${route.protocolId} (${route.protocol})`);
            addLeafNode(routeNode, 'Identifier', start + 1, BGP_LS_ID_BYTES, route.identifier);
            addBgpLsTlvs(routeNode, route.descriptors, start + 1 + BGP_LS_ID_BYTES);
        }
        addRouteFieldIfPresent(routeNode, 'Route Type', route.routeType);
        addRouteFieldIfPresent(routeNode, 'Route Type Name', route.routeTypeName);
        addRouteFieldIfPresent(routeNode, 'DQPN', route.dqpn);
        addRouteFieldIfPresent(routeNode, 'DQPN Bits', route.dqpnBits);
        addRouteFieldIfPresent(routeNode, 'NLRI Length', route.nlriLength);
        addRouteFieldIfPresent(routeNode, 'Raw NLRI', route.rawNlri);
        const attributes = getNlriRouteAttributes(route, safi);
        if (attributes.length) {
            const attributeNode = createTreeNode('Route Attributes', routeOffset, position - routeOffset, '', []);
            for (const [name, value] of attributes) addRouteFieldIfPresent(attributeNode, name, value);
            routeNode.children.push(attributeNode);
        }
        if (route.valid === false && Array.isArray(route.errors) && route.errors.length > 0) {
            addRouteFieldIfPresent(routeNode, 'Errors', route.errors.join('; '));
        }

        routes.push(routeNode.value);
        routeIndex += 1;
    }

    nlriNode.value = routes.join(', ');
    return nlriNode;
}

function formatMplsLabel(raw24) {
    if (raw24 === 0) {
        return 'No Label';
    }
    const label = raw24 >> MPLS_LABEL_SHIFT;
    const bottom = (raw24 & MPLS_BOTTOM_OF_STACK) !== 0;
    return `Label ${label}${bottom ? ' (Bottom)' : ''}`;
}

function addSrv6SidStructureNode(buffer, sidInfoNode, subSubOffset, length) {
    const structureNode = {
        name: 'SID Structure',
        offset: subSubOffset,
        length,
        value: '',
        children: []
    };

    const fields = [
        'Locator Block Length',
        'Locator Node Length',
        'Function Length',
        'Argument Length',
        'Transposition Length',
        'Transposition Offset'
    ];
    fields.forEach((name, relativeOffset) => {
        if (relativeOffset < length) {
            structureNode.children.push({
                name,
                offset: subSubOffset + relativeOffset,
                length: 1,
                value: buffer[subSubOffset + relativeOffset],
                children: []
            });
        }
    });
    structureNode.value = structureNode.children.map(child => `${child.name}: ${child.value}`).join(', ');
    sidInfoNode.children.push(structureNode);
}

function addSrv6ServiceDataSubSubTlvs(buffer, sidInfoNode, startOffset, endOffset) {
    let offset = startOffset;
    while (offset < endOffset) {
        if (offset + PREFIX_SID_HEADER_BYTES > endOffset) {
            sidInfoNode.children.push({
                name: 'Malformed Sub-Sub-TLV',
                offset,
                length: endOffset - offset,
                value: 'Truncated SRv6 Service Data Sub-Sub-TLV header',
                children: []
            });
            break;
        }

        const type = buffer[offset];
        const length = buffer.readUInt16BE(offset + 1);
        const valueOffset = offset + PREFIX_SID_HEADER_BYTES;
        const subSubNode = {
            name: `Sub-Sub-TLV ${type} (${bgpAddressFamily.getSrv6ServiceDataSubSubTlvTypeName(type)})`,
            offset,
            length: Math.min(PREFIX_SID_HEADER_BYTES + length, endOffset - offset),
            value: '',
            children: [
                {
                    name: 'Type',
                    offset,
                    length: 1,
                    value: `${type} (${bgpAddressFamily.getSrv6ServiceDataSubSubTlvTypeName(type)})`,
                    children: []
                },
                {
                    name: 'Length',
                    offset: offset + 1,
                    length: U16_BYTES,
                    value: length,
                    children: []
                }
            ]
        };
        sidInfoNode.children.push(subSubNode);

        if (valueOffset + length > endOffset) {
            subSubNode.value = 'Malformed: length exceeds SID Information Sub-TLV';
            break;
        }

        if (type === SID_STRUCTURE_SUB_SUB_TLV) {
            addSrv6SidStructureNode(buffer, subSubNode, valueOffset, length);
        } else {
            subSubNode.value = buffer.subarray(valueOffset, valueOffset + length).toString('hex');
        }
        offset = valueOffset + length;
    }
}

function addSrv6SidInformationNode(buffer, serviceNode, offset, length) {
    const sidInfoNode = {
        name: 'SRv6 SID Information',
        offset,
        length,
        value: '',
        children: []
    };
    serviceNode.children.push(sidInfoNode);

    if (length < SID_INFO_FIXED_BYTES) {
        sidInfoNode.value = `Malformed: length must be at least ${SID_INFO_FIXED_BYTES}`;
        return;
    }

    const sid = ipv6BufferToString(buffer.subarray(offset + 1, offset + SID_FLAGS_OFFSET), BgpConst.IPV6_HOST_LEN);
    const flags = buffer[offset + SID_FLAGS_OFFSET];
    const behavior = buffer.readUInt16BE(offset + SID_BEHAVIOR_OFFSET);
    const reserved2 = buffer[offset + SID_RESERVED_OFFSET];

    sidInfoNode.value = `${sid} ${bgpAddressFamily.getSrv6EndpointBehaviorName(behavior)}`;
    sidInfoNode.children.push(
        {
            name: 'Reserved',
            offset,
            length: 1,
            value: buffer[offset],
            children: []
        },
        {
            name: 'SRv6 SID',
            offset: offset + 1,
            length: BgpConst.IPV6_HOST_BYTE_LEN,
            value: sid,
            children: []
        },
        {
            name: 'Flags',
            offset: offset + SID_FLAGS_OFFSET,
            length: 1,
            value: `0x${flags.toString(16).padStart(2, '0')}`,
            children: []
        },
        {
            name: 'Endpoint Behavior',
            offset: offset + SID_BEHAVIOR_OFFSET,
            length: U16_BYTES,
            value: `${behavior} (${bgpAddressFamily.getSrv6EndpointBehaviorName(behavior)})`,
            children: []
        },
        {
            name: 'Reserved',
            offset: offset + SID_RESERVED_OFFSET,
            length: 1,
            value: reserved2,
            children: []
        }
    );

    addSrv6ServiceDataSubSubTlvs(buffer, sidInfoNode, offset + SID_INFO_FIXED_BYTES, offset + length);
}

function addSrv6ServiceTlvDetails(buffer, prefixSidNode, tlvNode, type, valueOffset, length) {
    const serviceName =
        type === PREFIX_SID_TLV.SRV6_L3_SERVICE
            ? 'SRv6 L3'
            : type === PREFIX_SID_TLV.SRV6_L2_SERVICE
              ? 'SRv6 L2'
              : type === PREFIX_SID_TLV.SRV6_VPN
                ? 'SRv6 VPN'
                : 'SRv6';
    if (length >= 1) {
        tlvNode.children.push({
            name: 'Reserved',
            offset: valueOffset,
            length: 1,
            value: buffer[valueOffset],
            children: []
        });
    }

    let offset = valueOffset + 1;
    const endOffset = valueOffset + length;
    const sidSummaries = [];
    while (offset < endOffset) {
        if (offset + PREFIX_SID_HEADER_BYTES > endOffset) {
            tlvNode.children.push({
                name: 'Malformed Sub-TLV',
                offset,
                length: endOffset - offset,
                value: 'Truncated SRv6 Service Sub-TLV header',
                children: []
            });
            break;
        }

        const subType = buffer[offset];
        const subLength = buffer.readUInt16BE(offset + 1);
        const subValueOffset = offset + PREFIX_SID_HEADER_BYTES;
        const subNode = {
            name: `Sub-TLV ${subType} (${bgpAddressFamily.getSrv6ServiceSubTlvTypeName(subType)})`,
            offset,
            length: Math.min(PREFIX_SID_HEADER_BYTES + subLength, endOffset - offset),
            value: '',
            children: []
        };
        tlvNode.children.push(subNode);

        if (subValueOffset + subLength > endOffset) {
            subNode.value = 'Malformed: length exceeds service TLV';
            break;
        }

        if (subType === SID_INFORMATION_SUB_TLV) {
            addSrv6SidInformationNode(buffer, subNode, subValueOffset, subLength);
            if (subLength >= SID_RESERVED_OFFSET) {
                const sid = ipv6BufferToString(
                    buffer.subarray(subValueOffset + 1, subValueOffset + SID_FLAGS_OFFSET),
                    BgpConst.IPV6_HOST_LEN
                );
                const behavior = buffer.readUInt16BE(subValueOffset + SID_BEHAVIOR_OFFSET);
                sidSummaries.push(`${sid} ${bgpAddressFamily.getSrv6EndpointBehaviorName(behavior)}`);
            }
        } else {
            subNode.value = buffer.subarray(subValueOffset, subValueOffset + subLength).toString('hex');
        }
        offset = subValueOffset + subLength;
    }

    if (sidSummaries.length > 0) {
        tlvNode.value = `${serviceName} ${sidSummaries.join(', ')}`;
        prefixSidNode.value = prefixSidNode.value ? `${prefixSidNode.value}, ${tlvNode.value}` : tlvNode.value;
    }
}

function addPrefixSidTlvDetails(buffer, prefixSidNode, tlvNode, type, valueOffset, length) {
    if (type === PREFIX_SID_TLV.LABEL_INDEX) {
        if (length >= 1) {
            tlvNode.children.push({
                name: 'Reserved',
                offset: valueOffset,
                length: 1,
                value: buffer[valueOffset],
                children: []
            });
        }
        if (length >= LABEL_INDEX_OFFSET) {
            tlvNode.children.push({
                name: 'Flags',
                offset: valueOffset + 1,
                length: U16_BYTES,
                value: `0x${buffer
                    .readUInt16BE(valueOffset + 1)
                    .toString(16)
                    .padStart(4, '0')}`,
                children: []
            });
        }
        if (length >= LABEL_INDEX_OFFSET + U32_BYTES) {
            const labelIndex = buffer.readUInt32BE(valueOffset + LABEL_INDEX_OFFSET);
            tlvNode.children.push({
                name: 'Label Index',
                offset: valueOffset + LABEL_INDEX_OFFSET,
                length: U32_BYTES,
                value: labelIndex,
                children: []
            });
            tlvNode.value = `Label-Index ${labelIndex}`;
            prefixSidNode.value = prefixSidNode.value
                ? `${prefixSidNode.value}, Label-Index ${labelIndex}`
                : `Label-Index ${labelIndex}`;
        }
        return;
    }

    if (type === PREFIX_SID_TLV.ORIGINATOR_SRGB) {
        if (length >= U16_BYTES) {
            tlvNode.children.push({
                name: 'Flags',
                offset: valueOffset,
                length: U16_BYTES,
                value: `0x${buffer.readUInt16BE(valueOffset).toString(16).padStart(4, '0')}`,
                children: []
            });
        }

        const ranges = [];
        let rangeOffset = valueOffset + U16_BYTES;
        let rangeIndex = 1;
        while (rangeOffset + SRGB_RANGE_BYTES <= valueOffset + length) {
            const start = readUint24BE(buffer, rangeOffset);
            const range = readUint24BE(buffer, rangeOffset + MPLS_ENTRY_BYTES);
            ranges.push(`${start}+${range}`);
            tlvNode.children.push({
                name: `SRGB Range ${rangeIndex}`,
                offset: rangeOffset,
                length: SRGB_RANGE_BYTES,
                value: `${start}+${range}`,
                children: [
                    {
                        name: 'Start Label',
                        offset: rangeOffset,
                        length: MPLS_ENTRY_BYTES,
                        value: start,
                        children: []
                    },
                    {
                        name: 'Range Size',
                        offset: rangeOffset + MPLS_ENTRY_BYTES,
                        length: MPLS_ENTRY_BYTES,
                        value: range,
                        children: []
                    }
                ]
            });
            rangeOffset += SRGB_RANGE_BYTES;
            rangeIndex += 1;
        }
        tlvNode.value = ranges.length > 0 ? `SRGB ${ranges.join(',')}` : 'SRGB';
        if (ranges.length > 0) {
            prefixSidNode.value = prefixSidNode.value
                ? `${prefixSidNode.value}, SRGB ${ranges.join(',')}`
                : `SRGB ${ranges.join(',')}`;
        }
    }

    if (
        [
            PREFIX_SID_TLV.SRV6_VPN,
            PREFIX_SID_TLV.SRV6_L3_SERVICE,
            PREFIX_SID_TLV.SRV6_L2_SERVICE,
            PREFIX_SID_TLV.SRV6_TRANSPORT
        ].includes(type)
    ) {
        addSrv6ServiceTlvDetails(buffer, prefixSidNode, tlvNode, type, valueOffset, length);
    }
}

function addPrefixSidAttributeNode(buffer, attrNode, valueOffset, attrLength) {
    const prefixSidNode = {
        name: 'PREFIX_SID',
        offset: valueOffset,
        length: attrLength,
        value: '',
        children: []
    };
    attrNode.children.push(prefixSidNode);

    let tlvOffset = valueOffset;
    const attrEnd = valueOffset + attrLength;
    while (tlvOffset < attrEnd) {
        if (tlvOffset + PREFIX_SID_HEADER_BYTES > attrEnd) {
            prefixSidNode.children.push({
                name: 'Malformed TLV',
                offset: tlvOffset,
                length: attrEnd - tlvOffset,
                value: 'Truncated Prefix-SID TLV header',
                children: []
            });
            break;
        }

        const type = buffer[tlvOffset];
        const length = buffer.readUInt16BE(tlvOffset + 1);
        const valueOffsetForTlv = tlvOffset + PREFIX_SID_HEADER_BYTES;
        const tlvEnd = valueOffsetForTlv + length;
        const tlvNode = {
            name: `TLV ${type} (${bgpAddressFamily.getBgpPrefixSidTlvTypeName(type)})`,
            offset: tlvOffset,
            length: Math.min(PREFIX_SID_HEADER_BYTES + length, attrEnd - tlvOffset),
            value: '',
            children: [
                {
                    name: 'Type',
                    offset: tlvOffset,
                    length: 1,
                    value: `${type} (${bgpAddressFamily.getBgpPrefixSidTlvTypeName(type)})`,
                    children: []
                },
                {
                    name: 'Length',
                    offset: tlvOffset + 1,
                    length: U16_BYTES,
                    value: length,
                    children: []
                }
            ]
        };
        prefixSidNode.children.push(tlvNode);

        if (tlvEnd > attrEnd) {
            tlvNode.value = 'Malformed: length exceeds attribute';
            break;
        }

        addPrefixSidTlvDetails(buffer, prefixSidNode, tlvNode, type, valueOffsetForTlv, length);
        if (!tlvNode.value) {
            tlvNode.value = buffer.subarray(valueOffsetForTlv, tlvEnd).toString('hex');
        }
        tlvOffset = tlvEnd;
    }
}

/**
 * Parse a BGP packet into a tree structure
 * @param {Buffer} buffer - The raw BGP packet buffer
 * @param {Object} tree - The tree structure to add BGP information to
 * @param {number} offset - Starting offset in the buffer
 * @returns {Object} Parse result with valid flag and tree structure
 */
function parseBgpPacket(buffer, tree, offset = 0) {
    try {
        // 检查缓冲区是否有效
        if (!Buffer.isBuffer(buffer) || buffer.length < offset + BgpConst.BGP_HEAD_LEN) {
            return {
                valid: false,
                error: 'Invalid buffer or buffer too small'
            };
        }

        let curOffset = offset;

        // 解析BGP头部
        const headerNode = {
            name: 'BGP Packet',
            offset: curOffset,
            length: buffer.length - curOffset,
            value: '',
            children: []
        };
        tree.children.push(headerNode);

        // 解析标记
        const markerNode = {
            name: 'Marker',
            offset: curOffset,
            length: BgpConst.BGP_MARKER_LEN,
            value: 'All ones (0xFF)',
            children: []
        };
        headerNode.children.push(markerNode);

        // 检查BGP标记是否有效（16字节的0xFF）
        const marker = buffer.subarray(curOffset, curOffset + BgpConst.BGP_MARKER_LEN);
        if (!marker.every(byte => byte === MARKER_BYTE)) {
            return {
                valid: false,
                error: 'Invalid BGP marker',
                tree
            };
        }
        curOffset += BgpConst.BGP_MARKER_LEN;

        // 解析长度
        const length = buffer.readUInt16BE(curOffset);
        const lengthNode = {
            name: 'Length',
            offset: curOffset,
            length: U16_BYTES,
            value: length,
            children: []
        };
        headerNode.children.push(lengthNode);
        curOffset += U16_BYTES;
        if (length < BgpConst.BGP_HEAD_LEN || length > BgpConst.BGP_MAX_PKT_SIZE) {
            return {
                valid: false,
                error: `Invalid BGP length ${length}`,
                tree
            };
        }
        const messageEndOffset = offset + length;

        // 解析类型
        const type = buffer[curOffset];
        const typeName = getBgpPacketTypeName(type);
        const typeNode = {
            name: 'Type',
            offset: curOffset,
            length: 1,
            value: `${type} (${typeName})`,
            children: []
        };
        headerNode.children.push(typeNode);
        curOffset += 1;

        // 检查缓冲区是否包含完整的数据包
        if (buffer.length < messageEndOffset) {
            return {
                valid: false,
                error: `Incomplete packet: expected ${length} bytes from offset ${offset}, got ${buffer.length - offset}`,
                tree
            };
        }

        // 根据消息类型解析消息体
        let payload = null;
        let newOffset = curOffset;

        switch (type) {
            case BgpConst.BGP_PACKET_TYPE.OPEN:
                newOffset = parseOpenMessageTree(buffer, curOffset, headerNode, messageEndOffset);
                break;
            case BgpConst.BGP_PACKET_TYPE.UPDATE:
                newOffset = parseUpdateMessageTree(buffer, curOffset, headerNode, messageEndOffset);
                break;
            case BgpConst.BGP_PACKET_TYPE.NOTIFICATION:
                newOffset = parseNotificationMessageTree(buffer, curOffset, headerNode, messageEndOffset);
                break;
            case BgpConst.BGP_PACKET_TYPE.KEEPALIVE:
                // Keepalive没有额外数据
                // messageBodyNode.value = 'No data (Keepalive message)';
                newOffset = curOffset;
                break;
            case BgpConst.BGP_PACKET_TYPE.ROUTE_REFRESH:
                newOffset = parseRouteRefreshMessageTree(buffer, curOffset, headerNode, messageEndOffset);
                break;
            default:
                return {
                    valid: false,
                    error: `Unknown packet type: ${type}`,
                    tree
                };
        }

        // 验证我们是否正确解析了所有内容
        if (newOffset - offset !== length) {
            logger.warn(`BGP parsing mismatch: expected length ${length}, actual parsed length ${newOffset - offset}`);
        }

        // 更新头节点长度
        headerNode.length = length;

        return {
            valid: true,
            payload,
            nextOffset: messageEndOffset,
            length
        };
    } catch (error) {
        return {
            valid: false,
            error: `Error parsing BGP packet tree: ${error.message}`
        };
    }
}

/**
 * Parse BGP OPEN message into a tree structure
 * @param {Buffer} buffer - Raw BGP packet buffer
 * @param {Object} parentNode - Parent tree node to attach the parsing results
 * @returns {number} The new offset after parsing the message
 */
function parseOpenMessageTree(buffer, curOffset, parentNode, messageEndOffset) {
    // 版本
    const version = buffer[curOffset];
    const versionNode = {
        name: 'Version',
        offset: curOffset,
        length: 1,
        value: version,
        children: []
    };
    parentNode.children.push(versionNode);
    curOffset += 1;

    // ASN
    const asn = buffer.readUInt16BE(curOffset);
    const asnNode = {
        name: 'ASN',
        offset: curOffset,
        length: U16_BYTES,
        value: asn,
        children: []
    };
    parentNode.children.push(asnNode);
    curOffset += U16_BYTES;

    // 保持时间
    const holdTime = buffer.readUInt16BE(curOffset);
    const holdTimeNode = {
        name: 'Hold Time',
        offset: curOffset,
        length: U16_BYTES,
        value: holdTime,
        children: []
    };
    parentNode.children.push(holdTimeNode);
    curOffset += U16_BYTES;

    // BGP标识符（路由器ID）
    const ipStr = ipv4BufferToString(buffer.subarray(curOffset, curOffset + BgpConst.IP_HOST_BYTE_LEN));
    const bgpIdNode = {
        name: 'BGP Identifier (Router ID)',
        offset: curOffset,
        length: BgpConst.IP_HOST_BYTE_LEN,
        value: ipStr,
        children: []
    };
    parentNode.children.push(bgpIdNode);
    curOffset += BgpConst.IP_HOST_BYTE_LEN;

    // 可选参数长度
    const optParamLen = buffer[curOffset];
    const optParamLenNode = {
        name: 'Optional Parameters Length',
        offset: curOffset,
        length: 1,
        value: optParamLen,
        children: []
    };
    parentNode.children.push(optParamLenNode);
    curOffset += 1;

    // Optional Parameters
    if (optParamLen > 0) {
        const optParamsNode = {
            name: 'Optional Parameters',
            offset: curOffset,
            length: optParamLen,
            value: '',
            children: []
        };
        parentNode.children.push(optParamsNode);

        const optParamsEnd = Math.min(curOffset + optParamLen, messageEndOffset);

        while (curOffset < optParamsEnd) {
            if (curOffset + OPEN_PARAMETER_HEADER_BYTES > optParamsEnd) {
                optParamsNode.children.push(
                    createTreeNode(
                        'Malformed Parameter',
                        curOffset,
                        optParamsEnd - curOffset,
                        'Truncated parameter header'
                    )
                );
                break;
            }

            const paramType = buffer[curOffset];
            const paramLen = buffer[curOffset + 1];

            const paramNode = {
                name: `Parameter (Type: ${paramType})`,
                offset: curOffset,
                length: paramLen + OPEN_PARAMETER_HEADER_BYTES, // Including type and length fields
                value: '',
                children: []
            };
            optParamsNode.children.push(paramNode);

            // Parameter Type
            const paramTypeNode = {
                name: 'Parameter Type',
                offset: curOffset,
                length: 1,
                value: paramType,
                children: []
            };
            paramNode.children.push(paramTypeNode);

            // Parameter Length
            const paramLenNode = {
                name: 'Parameter Length',
                offset: curOffset + 1,
                length: 1,
                value: paramLen,
                children: []
            };
            paramNode.children.push(paramLenNode);

            curOffset += OPEN_PARAMETER_HEADER_BYTES;

            // Parameter type 2 is capability
            if (paramType === BgpConst.BGP_OPEN_OPT_TYPE.OPT_TYPE) {
                const capabilitiesNode = {
                    name: 'Capabilities',
                    offset: curOffset,
                    length: paramLen,
                    value: '',
                    children: []
                };
                paramNode.children.push(capabilitiesNode);

                let capOffset = curOffset;
                const capEndOffset = Math.min(capOffset + paramLen, optParamsEnd);

                while (capOffset < capEndOffset) {
                    if (capOffset + CAPABILITY_HEADER_BYTES > capEndOffset) {
                        capabilitiesNode.children.push(
                            createTreeNode(
                                'Malformed Capability',
                                capOffset,
                                capEndOffset - capOffset,
                                'Truncated capability header'
                            )
                        );
                        break;
                    }

                    const capCode = buffer[capOffset];
                    const capLen = buffer[capOffset + 1];

                    const capabilityNode = {
                        name: `Capability (Code: ${capCode} - ${getBgpOpenCapabilityName(capCode)})`,
                        offset: capOffset,
                        length: capLen + CAPABILITY_HEADER_BYTES, // Including code and length fields
                        value: '',
                        children: []
                    };
                    capabilitiesNode.children.push(capabilityNode);

                    // Capability Code
                    const capCodeNode = {
                        name: 'Code',
                        offset: capOffset,
                        length: 1,
                        value: `${capCode} (${getBgpOpenCapabilityName(capCode)})`,
                        children: []
                    };
                    capabilityNode.children.push(capCodeNode);

                    // Capability Length
                    const capLenNode = {
                        name: 'Length',
                        offset: capOffset + 1,
                        length: 1,
                        value: capLen,
                        children: []
                    };
                    capabilityNode.children.push(capLenNode);

                    capOffset += CAPABILITY_HEADER_BYTES;

                    // Capability Value
                    if (capLen > 0) {
                        let valueOffset = capOffset;

                        // Parse capability-specific data
                        switch (capCode) {
                            case BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS:
                                if (capLen >= MP_CAPABILITY_BYTES) {
                                    const afi = buffer.readUInt16BE(valueOffset);
                                    const afiNode = {
                                        name: 'AFI',
                                        offset: valueOffset,
                                        length: U16_BYTES,
                                        value: `${afi} (${getBgpAfiName(afi)})`,
                                        children: []
                                    };
                                    capabilityNode.children.push(afiNode);
                                    valueOffset += U16_BYTES;

                                    const reserved = buffer[valueOffset];
                                    const reservedNode = {
                                        name: 'Reserved',
                                        offset: valueOffset,
                                        length: 1,
                                        value: reserved,
                                        children: []
                                    };
                                    capabilityNode.children.push(reservedNode);
                                    valueOffset += 1;

                                    const safi = buffer[valueOffset];
                                    const safiNode = {
                                        name: 'SAFI',
                                        offset: valueOffset,
                                        length: 1,
                                        value: `${safi} (${getBgpSafiName(safi)})`,
                                        children: []
                                    };
                                    capabilityNode.children.push(safiNode);
                                }
                                break;

                            case BgpConst.BGP_OPEN_CAP_CODE.ENHANCED_UNREACHABILITY:
                                if (capLen === 1 && valueOffset < capEndOffset) {
                                    addLeafNode(
                                        capabilityNode,
                                        'Aggregation (A)',
                                        valueOffset,
                                        1,
                                        Number((buffer[valueOffset] & UNREACHABILITY_AGGREGATION) !== 0)
                                    );
                                    addLeafNode(
                                        capabilityNode,
                                        'Reserved',
                                        valueOffset,
                                        1,
                                        buffer[valueOffset] & ~UNREACHABILITY_AGGREGATION
                                    );
                                }
                                break;

                            case BgpConst.BGP_OPEN_CAP_CODE.FOUR_OCTET_AS:
                                if (capLen >= U32_BYTES) {
                                    const as4 = buffer.readUInt32BE(valueOffset);
                                    const as4Node = {
                                        name: '4-Octet AS Number',
                                        offset: valueOffset,
                                        length: U32_BYTES,
                                        value: as4,
                                        children: []
                                    };
                                    capabilityNode.children.push(as4Node);
                                }
                                break;

                            case BgpConst.BGP_OPEN_CAP_CODE.BGP_ROLE:
                                if (capLen >= 1) {
                                    const role = buffer[valueOffset];
                                    const roleNode = {
                                        name: 'Role',
                                        offset: valueOffset,
                                        length: 1,
                                        value: `${role} (${getBgpOpenRoleName(role)})`,
                                        children: []
                                    };
                                    capabilityNode.children.push(roleNode);
                                }
                                break;

                            case BgpConst.BGP_OPEN_CAP_CODE.EXTENDED_NEXT_HOP_ENCODING: {
                                let tupleOffset = valueOffset;
                                let tupleIndex = 0;
                                const tupleEnd = valueOffset + capLen;
                                const tupleSummaries = [];
                                while (tupleOffset + EXTENDED_NEXT_HOP_TUPLE_BYTES <= tupleEnd) {
                                    const afi = buffer.readUInt16BE(tupleOffset);
                                    const safi = buffer.readUInt16BE(tupleOffset + U16_BYTES);
                                    const nextHopAfi = buffer.readUInt16BE(tupleOffset + U32_BYTES);
                                    const tupleNode = createTreeNode(
                                        `Next Hop Tuple ${tupleIndex + 1}`,
                                        tupleOffset,
                                        EXTENDED_NEXT_HOP_TUPLE_BYTES,
                                        `${getBgpAfiName(afi)}/${getBgpSafiName(safi)}/${getIpTypeName(nextHopAfi)}`,
                                        []
                                    );
                                    capabilityNode.children.push(tupleNode);
                                    addLeafNode(
                                        tupleNode,
                                        'AFI',
                                        tupleOffset,
                                        U16_BYTES,
                                        `${afi} (${getBgpAfiName(afi)})`
                                    );
                                    addLeafNode(
                                        tupleNode,
                                        'SAFI',
                                        tupleOffset + U16_BYTES,
                                        U16_BYTES,
                                        `${safi} (${getBgpSafiName(safi)})`
                                    );
                                    addLeafNode(
                                        tupleNode,
                                        'Next Hop AFI',
                                        tupleOffset + U32_BYTES,
                                        U16_BYTES,
                                        `${nextHopAfi} (${getIpTypeName(nextHopAfi)})`
                                    );
                                    tupleSummaries.push(tupleNode.value);
                                    tupleOffset += EXTENDED_NEXT_HOP_TUPLE_BYTES;
                                    tupleIndex += 1;
                                }
                                if (tupleOffset < tupleEnd) {
                                    capabilityNode.children.push(
                                        createTreeNode(
                                            'Trailing Data',
                                            tupleOffset,
                                            tupleEnd - tupleOffset,
                                            formatHex(buffer, tupleOffset, tupleEnd),
                                            []
                                        )
                                    );
                                }
                                capabilityNode.value = tupleSummaries.join(', ');
                                break;
                            }

                            case BgpConst.BGP_OPEN_CAP_CODE.ADD_PATH: {
                                let tupleOffset = valueOffset;
                                let tupleIndex = 0;
                                const tupleEnd = valueOffset + capLen;
                                const tupleSummaries = [];
                                while (tupleOffset + ADD_PATH_TUPLE_BYTES <= tupleEnd) {
                                    const afi = buffer.readUInt16BE(tupleOffset);
                                    const safi = buffer[tupleOffset + U16_BYTES];
                                    const sendReceive = buffer[tupleOffset + AFI_SAFI_BYTES];
                                    const tupleNode = createTreeNode(
                                        `ADD-PATH Tuple ${tupleIndex + 1}`,
                                        tupleOffset,
                                        ADD_PATH_TUPLE_BYTES,
                                        `${getBgpAfiName(afi)}/${getBgpSafiName(safi)}: ${getBgpAddPathTypeName(sendReceive)}`,
                                        []
                                    );
                                    capabilityNode.children.push(tupleNode);
                                    addLeafNode(
                                        tupleNode,
                                        'AFI',
                                        tupleOffset,
                                        U16_BYTES,
                                        `${afi} (${getBgpAfiName(afi)})`
                                    );
                                    addLeafNode(
                                        tupleNode,
                                        'SAFI',
                                        tupleOffset + U16_BYTES,
                                        1,
                                        `${safi} (${getBgpSafiName(safi)})`
                                    );
                                    addLeafNode(
                                        tupleNode,
                                        'Send/Receive',
                                        tupleOffset + AFI_SAFI_BYTES,
                                        1,
                                        `${sendReceive} (${getBgpAddPathTypeName(sendReceive)})`
                                    );
                                    tupleSummaries.push(tupleNode.value);
                                    tupleOffset += ADD_PATH_TUPLE_BYTES;
                                    tupleIndex += 1;
                                }
                                if (tupleOffset < tupleEnd) {
                                    capabilityNode.children.push(
                                        createTreeNode(
                                            'Trailing Data',
                                            tupleOffset,
                                            tupleEnd - tupleOffset,
                                            formatHex(buffer, tupleOffset, tupleEnd),
                                            []
                                        )
                                    );
                                }
                                capabilityNode.value = tupleSummaries.join(', ');
                                break;
                            }

                            default: {
                                const valueNode = {
                                    name: 'Value',
                                    offset: valueOffset,
                                    length: capLen,
                                    value: buffer.subarray(valueOffset, valueOffset + capLen).toString('hex'),
                                    children: []
                                };
                                capabilityNode.children.push(valueNode);
                            }
                        }
                    }

                    capOffset = Math.min(capOffset + capLen, capEndOffset);
                }
                curOffset = Math.min(curOffset + paramLen, optParamsEnd);
            } else {
                // For other parameter types
                const paramValueNode = {
                    name: 'Parameter Value',
                    offset: curOffset,
                    length: paramLen,
                    value: buffer.subarray(curOffset, curOffset + paramLen).toString('hex'),
                    children: []
                };
                paramNode.children.push(paramValueNode);
                curOffset = Math.min(curOffset + paramLen, optParamsEnd);
            }
        }
    }

    return curOffset;
}

function addAsPathNode(buffer, attrNode, valueOffset, attrValueEnd, typeCode) {
    const asPathNode = createTreeNode(getBgpPathAttrTypeName(typeCode), valueOffset, attrValueEnd - valueOffset);
    attrNode.children.push(asPathNode);

    const { segments, asnSize, errors } = parseAsPath(
        buffer.subarray(valueOffset, attrValueEnd),
        typeCode === BgpConst.BGP_PATH_ATTR.AS4_PATH ? U32_BYTES : undefined
    );
    let offset = valueOffset;
    const summaries = [];
    for (const { type, typeName, asNumbers } of segments) {
        const summary = `${typeName}: ${formatAsPath([{ type, asNumbers }])}`;
        const segmentNode = createTreeNode(
            `Segment ${summaries.length + 1} (${typeName})`,
            offset,
            AS_SEGMENT_HEADER_BYTES + asNumbers.length * asnSize,
            summary
        );
        asPathNode.children.push(segmentNode);
        addLeafNode(segmentNode, 'Type', offset, 1, `${type} (${typeName})`);
        addLeafNode(segmentNode, 'Length', offset + 1, 1, asNumbers.length);
        offset += AS_SEGMENT_HEADER_BYTES;
        asNumbers.forEach((asn, i) => {
            addLeafNode(segmentNode, `AS${i + 1}`, offset, asnSize, asn);
            offset += asnSize;
        });
        summaries.push(summary);
    }
    if (errors.length) addLeafNode(asPathNode, 'Malformed Segment', offset, attrValueEnd - offset, errors[0]);
    asPathNode.value = summaries.join(' ');
}

function addAggregatorNode(buffer, attrNode, valueOffset, attrLength, nodeName) {
    const asnSize = attrLength - BgpConst.IP_HOST_BYTE_LEN;
    const aggregatorNode = createTreeNode(nodeName, valueOffset, attrLength, '', []);
    attrNode.children.push(aggregatorNode);
    const aggregatorAs = asnSize === U16_BYTES ? buffer.readUInt16BE(valueOffset) : buffer.readUInt32BE(valueOffset);
    const aggregatorIpOffset = valueOffset + asnSize;
    const aggregatorIp = ipv4BufferToString(
        buffer.subarray(aggregatorIpOffset, aggregatorIpOffset + BgpConst.IP_HOST_BYTE_LEN),
        BgpConst.IP_HOST_LEN
    );

    addLeafNode(aggregatorNode, 'AS', valueOffset, asnSize, aggregatorAs);
    addLeafNode(aggregatorNode, 'IP', aggregatorIpOffset, BgpConst.IP_HOST_BYTE_LEN, aggregatorIp);
    aggregatorNode.value = `AS: ${aggregatorAs}, IP: ${aggregatorIp}`;
}

function addCommunitiesNode(buffer, attrNode, valueOffset, attrValueEnd) {
    const communitiesNode = createTreeNode('Communities', valueOffset, attrValueEnd - valueOffset);
    attrNode.children.push(communitiesNode);
    const values = [];
    let position = valueOffset;
    while (position + U32_BYTES <= attrValueEnd) {
        const community = parseStandardCommunity(buffer.subarray(position, position + U32_BYTES));
        const node = createTreeNode(`Community ${values.length + 1}`, position, U32_BYTES, community.display);
        addLeafNode(node, 'High-order', position, U16_BYTES, buffer.readUInt16BE(position));
        addLeafNode(node, 'Low-order', position + U16_BYTES, U16_BYTES, buffer.readUInt16BE(position + U16_BYTES));
        if (community.name) addLeafNode(node, 'Name', position, U32_BYTES, community.name);
        if (community.description) addLeafNode(node, 'Description', position, U32_BYTES, community.description);
        communitiesNode.children.push(node);
        values.push(community.display);
        position += U32_BYTES;
    }
    if (position < attrValueEnd) {
        addLeafNode(
            communitiesNode,
            'Trailing Data',
            position,
            attrValueEnd - position,
            formatHex(buffer, position, attrValueEnd)
        );
    }
    communitiesNode.value = values.join(', ');
}

function addExtendedCommunityFields(node, community, offset) {
    const fields = community.fields || {};
    const wideAdministrator = fields.administratorType === 'IPv4' || fields.administratorType === 'AS4';
    const endByte = EXTENDED_COMMUNITY_BYTES - 1;
    const endWord = EXTENDED_COMMUNITY_BYTES - U16_BYTES;
    const endDword = EXTENDED_COMMUNITY_BYTES - U32_BYTES;
    const globalBytes = wideAdministrator ? U32_BYTES : U16_BYTES;
    const localBytes = wideAdministrator ? U16_BYTES : U32_BYTES;
    const metadata = {
        globalAdministrator: ['Global Administrator', COMMUNITY_HEADER_BYTES, globalBytes],
        localAdministrator: ['Local Administrator', COMMUNITY_HEADER_BYTES + globalBytes, localBytes],
        administratorType: ['Administrator Type', 0, 1],
        flags: ['Flags', COMMUNITY_HEADER_BYTES, ['color', 'l2Attributes'].includes(community.kind) ? U16_BYTES : 1],
        color: ['Color', endDword, U32_BYTES],
        colorOnly: ['Color-Only Type (CO)', COMMUNITY_HEADER_BYTES, 1],
        bandwidthBytesPerSecond: ['Bandwidth (bytes/s)', endDword, U32_BYTES],
        bandwidthBitsPerSecond: ['Bandwidth (bits/s)', endDword, U32_BYTES],
        trafficRateId: ['Traffic Rate ID', COMMUNITY_HEADER_BYTES, U16_BYTES],
        rateBytesPerSecond: ['Traffic Rate (bytes/s)', endDword, U32_BYTES],
        ratePacketsPerSecond: ['Traffic Rate (packets/s)', endDword, U32_BYTES],
        dscp: ['DSCP', endByte, 1],
        tunnelType: ['Tunnel Type', endWord, U16_BYTES],
        tunnelTypeName: ['Tunnel Type Name', endWord, U16_BYTES],
        validationState: ['Validation State', endByte, 1],
        validationStateName: ['Validation State Name', endByte, 1],
        sticky: ['Sticky MAC', COMMUNITY_HEADER_BYTES, 1],
        sequenceNumber: ['Sequence Number', endDword, U32_BYTES],
        singleActive: ['Single-Active', COMMUNITY_HEADER_BYTES, 1],
        redundancyMode: ['Redundancy Mode', COMMUNITY_HEADER_BYTES, 1],
        label: ['MPLS Label', EXTENDED_COMMUNITY_BYTES - MPLS_ENTRY_BYTES, MPLS_ENTRY_BYTES],
        esImport: ['ES-Import Route Target', COMMUNITY_HEADER_BYTES, ETH_MAC_LEN],
        macAddress: ["Router's MAC", COMMUNITY_HEADER_BYTES, ETH_MAC_LEN],
        controlWord: ['Control Word', COMMUNITY_HEADER_BYTES, U16_BYTES],
        primary: ['Primary', COMMUNITY_HEADER_BYTES, U16_BYTES],
        backup: ['Backup', COMMUNITY_HEADER_BYTES, U16_BYTES],
        mtu: ['MTU', endDword, U16_BYTES],
        leaf: ['Leaf', COMMUNITY_HEADER_BYTES, 1]
    };
    for (const [key, value] of Object.entries(fields)) {
        const [label, start, length] = metadata[key] || [key, 0, EXTENDED_COMMUNITY_BYTES];
        addLeafNode(node, label, offset + start, length, typeof value === 'boolean' ? (value ? 'Yes' : 'No') : value);
    }
    if (community.name) addLeafNode(node, 'Name', offset, EXTENDED_COMMUNITY_BYTES, community.name);
    if (community.description)
        addLeafNode(node, 'Description', offset, EXTENDED_COMMUNITY_BYTES, community.description);
    addLeafNode(node, 'Transitive', offset, 1, community.transitive ? 'Yes' : 'No');
    for (const message of [...(community.warnings || []), ...(community.errors || [])]) {
        addLeafNode(node, 'Diagnostic', offset, EXTENDED_COMMUNITY_BYTES, message);
    }
}

function addExtendedCommunitiesNode(buffer, attrNode, valueOffset, attrValueEnd) {
    const extNode = createTreeNode('Extended Communities', valueOffset, attrValueEnd - valueOffset, '', []);
    attrNode.children.push(extNode);

    const communities = [];
    let commOffset = valueOffset;
    let index = 0;
    while (commOffset < attrValueEnd) {
        const commLength = Math.min(EXTENDED_COMMUNITY_BYTES, attrValueEnd - commOffset);
        const commBuffer = buffer.subarray(commOffset, commOffset + commLength);
        let formatted;
        let community;
        try {
            if (commLength === EXTENDED_COMMUNITY_BYTES) community = parseExtendedCommunity(commBuffer);
            formatted = community ? community.formatted : `truncated(${commBuffer.toString('hex')})`;
        } catch (_error) {
            formatted = `unknown(${commBuffer.toString('hex')})`;
        }

        const commNode = createTreeNode(`Extended Community ${index + 1}`, commOffset, commLength, formatted, []);
        extNode.children.push(commNode);
        if (commLength >= 1) {
            addLeafNode(commNode, 'Type', commOffset, 1, `0x${buffer[commOffset].toString(16).padStart(2, '0')}`);
        }
        if (commLength >= COMMUNITY_HEADER_BYTES) {
            addLeafNode(
                commNode,
                'Sub-Type',
                commOffset + 1,
                1,
                `0x${buffer[commOffset + 1].toString(16).padStart(2, '0')}`
            );
        }
        if (commLength > COMMUNITY_HEADER_BYTES) {
            addLeafNode(
                commNode,
                'Value',
                commOffset + COMMUNITY_HEADER_BYTES,
                commLength - COMMUNITY_HEADER_BYTES,
                formatHex(buffer, commOffset + COMMUNITY_HEADER_BYTES, commOffset + commLength)
            );
        }
        if (community) addExtendedCommunityFields(commNode, community, commOffset);
        communities.push(formatted);
        commOffset += commLength;
        index += 1;
    }

    extNode.value = communities.join(', ');
}

function addPmsiTunnelNode(buffer, attrNode, valueOffset, attrValueEnd) {
    const pmsiNode = createTreeNode('PMSI Tunnel', valueOffset, attrValueEnd - valueOffset, '', []);
    attrNode.children.push(pmsiNode);

    if (attrValueEnd - valueOffset < PMSI_HEADER_BYTES) {
        pmsiNode.value = 'Truncated';
        addLeafNode(
            pmsiNode,
            'Raw Value',
            valueOffset,
            attrValueEnd - valueOffset,
            formatHex(buffer, valueOffset, attrValueEnd)
        );
        return;
    }

    const flags = buffer[valueOffset];
    const tunnelType = buffer[valueOffset + 1];
    const rawLabel = readUint24BE(buffer, valueOffset + PMSI_LABEL_OFFSET);
    const label = formatMplsLabel(rawLabel);
    const tunnelTypeName = bgpAddressFamily.getPmsiTunnelTypeName(tunnelType);

    addLeafNode(pmsiNode, 'Flags', valueOffset, 1, `0x${flags.toString(16).padStart(2, '0')}`);
    addLeafNode(pmsiNode, 'Tunnel Type', valueOffset + 1, 1, `${tunnelType} (${tunnelTypeName})`);
    addLeafNode(pmsiNode, 'MPLS Label', valueOffset + PMSI_LABEL_OFFSET, MPLS_ENTRY_BYTES, label);
    if (valueOffset + PMSI_HEADER_BYTES < attrValueEnd) {
        addLeafNode(
            pmsiNode,
            'Tunnel Identifier',
            valueOffset + PMSI_HEADER_BYTES,
            attrValueEnd - valueOffset - PMSI_HEADER_BYTES,
            formatHex(buffer, valueOffset + PMSI_HEADER_BYTES, attrValueEnd)
        );
    }

    pmsiNode.value = `${tunnelTypeName}, ${label}`;
}

function addSrPolicySubTlvNodes(parent, subTlvs, offset) {
    for (const tlv of subTlvs) {
        const start = offset + tlv.offset;
        const node = createTreeNode(tlv.name, start, tlv.headerLength + tlv.length, String(tlv.value), []);
        parent.children.push(node);
        addLeafNode(node, 'Type', start, 1, tlv.type);
        addLeafNode(node, 'Length', start + 1, tlv.headerLength - 1, tlv.length);
        if (tlv.subTlvs) addSrPolicySubTlvNodes(node, tlv.subTlvs, start + tlv.headerLength + 1);
    }
}

function addTunnelEncapsulationNode(buffer, attrNode, valueOffset, attrValueEnd) {
    const encapNode = createTreeNode('Tunnel Encapsulation', valueOffset, attrValueEnd - valueOffset, '', []);
    attrNode.children.push(encapNode);

    let tlvOffset = valueOffset;
    let tlvIndex = 0;
    const summaries = [];
    while (tlvOffset < attrValueEnd) {
        if (tlvOffset + TLV_HEADER_BYTES > attrValueEnd) {
            encapNode.children.push(
                createTreeNode('Malformed TLV', tlvOffset, attrValueEnd - tlvOffset, 'Truncated tunnel TLV header')
            );
            break;
        }

        const tunnelType = buffer.readUInt16BE(tlvOffset);
        const tunnelTypeName = bgpAddressFamily.getBgpTunnelTypeName(tunnelType);
        const tlvLength = buffer.readUInt16BE(tlvOffset + U16_BYTES);
        const valueStart = tlvOffset + TLV_HEADER_BYTES;
        const valueEnd = Math.min(valueStart + tlvLength, attrValueEnd);
        const tlvNode = createTreeNode(
            `Tunnel TLV ${tlvIndex + 1}`,
            tlvOffset,
            Math.min(TLV_HEADER_BYTES + tlvLength, attrValueEnd - tlvOffset),
            tunnelTypeName,
            []
        );
        encapNode.children.push(tlvNode);
        addLeafNode(tlvNode, 'Tunnel Type', tlvOffset, U16_BYTES, `${tunnelType} (${tunnelTypeName})`);
        addLeafNode(tlvNode, 'Length', tlvOffset + U16_BYTES, U16_BYTES, tlvLength);
        if (tunnelType === SR_POLICY_TUNNEL_TYPE && valueEnd === valueStart + tlvLength) {
            const errors = [];
            addSrPolicySubTlvNodes(
                tlvNode,
                parseSrPolicySubTlvs(buffer.subarray(valueStart, valueEnd), errors),
                valueStart
            );
            if (errors.length) addLeafNode(tlvNode, 'Errors', valueStart, tlvLength, errors.join('; '));
        } else if (valueStart < valueEnd) {
            addLeafNode(tlvNode, 'Value', valueStart, valueEnd - valueStart, formatHex(buffer, valueStart, valueEnd));
        }

        summaries.push(tunnelTypeName);
        if (valueStart + tlvLength > attrValueEnd) {
            tlvNode.value = `${tunnelTypeName} (length exceeds attribute)`;
            break;
        }
        tlvOffset = valueStart + tlvLength;
        tlvIndex += 1;
    }

    encapNode.value = summaries.join(', ');
}

/**
 * Parse BGP UPDATE message into a tree structure
 * @param {Buffer} buffer - Raw BGP packet buffer
 * @param {Object} parentNode - Parent tree node to attach the parsing results
 * @returns {number} The new offset after parsing the message
 */
function parseUpdateMessageTree(buffer, curOffset, parentNode, messageEndOffset) {
    // Withdrawn Routes Length
    const withdrawnRoutesLength = buffer.readUInt16BE(curOffset);
    const withdrawnRoutesLengthNode = {
        name: 'Withdrawn Routes Length',
        offset: curOffset,
        length: U16_BYTES,
        value: withdrawnRoutesLength,
        children: []
    };
    parentNode.children.push(withdrawnRoutesLengthNode);
    curOffset += U16_BYTES;

    // Withdrawn Routes
    if (withdrawnRoutesLength > 0) {
        const withdrawnRoutesNode = {
            name: 'Withdrawn Routes',
            offset: curOffset,
            length: withdrawnRoutesLength,
            value: '',
            children: []
        };
        parentNode.children.push(withdrawnRoutesNode);

        const withdrawnRoutesEnd = Math.min(curOffset + withdrawnRoutesLength, messageEndOffset);
        let routeIndex = 0;

        while (curOffset < withdrawnRoutesEnd) {
            const prefixLength = buffer[curOffset];
            const prefixBytes = Math.ceil(prefixLength / OCTET_BITS);

            const prefixNode = {
                name: `Route ${routeIndex + 1}`,
                offset: curOffset,
                length: 1 + prefixBytes, // Length field + prefix bytes
                value: '',
                children: []
            };
            withdrawnRoutesNode.children.push(prefixNode);

            // Prefix Length
            const prefixLengthNode = {
                name: 'Prefix Length',
                offset: curOffset,
                length: 1,
                value: prefixLength,
                children: []
            };
            prefixNode.children.push(prefixLengthNode);
            curOffset += 1;

            // Extract the prefix
            if (prefixBytes > 0) {
                const prefixBuffer = buffer.subarray(curOffset, curOffset + prefixBytes);
                const prefix = ipv4BufferToString(prefixBuffer, prefixLength);

                const prefixValueNode = {
                    name: 'Prefix',
                    offset: curOffset,
                    length: prefixBytes,
                    value: prefix,
                    children: []
                };
                prefixNode.children.push(prefixValueNode);
                curOffset += prefixBytes;

                prefixNode.value = `${prefixLength} bits: ${prefix}`;
            } else {
                prefixNode.value = `${prefixLength} bits: 0.0.0.0`;
            }

            routeIndex++;
        }
    }

    // Path Attributes Length
    const pathAttributesLength = buffer.readUInt16BE(curOffset);
    const pathAttributesLengthNode = {
        name: 'Path Attributes Length',
        offset: curOffset,
        length: U16_BYTES,
        value: pathAttributesLength,
        children: []
    };
    parentNode.children.push(pathAttributesLengthNode);
    curOffset += U16_BYTES;

    // Path Attributes
    if (pathAttributesLength > 0) {
        const pathAttributesEnd = Math.min(curOffset + pathAttributesLength, messageEndOffset);
        const pathAttributesNode = {
            name: 'Path Attributes',
            offset: curOffset,
            length: pathAttributesEnd - curOffset,
            value: '',
            children: []
        };
        parentNode.children.push(pathAttributesNode);

        while (curOffset < pathAttributesEnd) {
            const attrFlags = buffer[curOffset];

            // Check if extended length bit is set
            const extendedLength = (attrFlags & BgpConst.BGP_PATH_ATTR_FLAGS.EXTENDED_LENGTH) !== 0;
            const attrLengthSize = extendedLength ? U16_BYTES : 1;
            const headerLength = ATTRIBUTE_LENGTH_OFFSET + attrLengthSize;
            if (curOffset + headerLength > pathAttributesEnd) {
                addLeafNode(
                    pathAttributesNode,
                    'Malformed Attribute Header',
                    curOffset,
                    pathAttributesEnd - curOffset,
                    'Truncated'
                );
                curOffset = pathAttributesEnd;
                break;
            }

            const attrTypeCode = buffer[curOffset + 1];
            const attrLength = extendedLength
                ? buffer.readUInt16BE(curOffset + ATTRIBUTE_LENGTH_OFFSET)
                : buffer[curOffset + ATTRIBUTE_LENGTH_OFFSET];
            const valueOffset = curOffset + headerLength;
            const attrValueEnd = Math.min(valueOffset + attrLength, pathAttributesEnd);

            const attrNode = {
                name: `Attribute (Type: ${attrTypeCode} - ${getBgpPathAttrTypeName(attrTypeCode)})`,
                offset: curOffset,
                length: attrValueEnd - curOffset,
                value: '',
                children: []
            };
            pathAttributesNode.children.push(attrNode);

            // Attribute Flags
            const flagsStr = [
                attrFlags & BgpConst.BGP_PATH_ATTR_FLAGS.OPTIONAL ? 'OPTIONAL' : '',
                attrFlags & BgpConst.BGP_PATH_ATTR_FLAGS.TRANSITIVE ? 'TRANSITIVE' : '',
                attrFlags & BgpConst.BGP_PATH_ATTR_FLAGS.PARTIAL ? 'PARTIAL' : '',
                attrFlags & BgpConst.BGP_PATH_ATTR_FLAGS.EXTENDED_LENGTH ? 'EXTENDED_LENGTH' : ''
            ]
                .filter(Boolean)
                .join('|');

            const attrFlagsNode = {
                name: 'Flags',
                offset: curOffset,
                length: 1,
                value: `0x${attrFlags.toString(16)} (${flagsStr})`,
                children: []
            };
            attrNode.children.push(attrFlagsNode);

            // Attribute Type
            const attrTypeNode = {
                name: 'Type',
                offset: curOffset + 1,
                length: 1,
                value: `${attrTypeCode} (${getBgpPathAttrTypeName(attrTypeCode)})`,
                children: []
            };
            attrNode.children.push(attrTypeNode);

            // Attribute Length
            const attrLengthNode = {
                name: 'Length',
                offset: curOffset + ATTRIBUTE_LENGTH_OFFSET,
                length: attrLengthSize,
                value: attrLength,
                children: []
            };
            attrNode.children.push(attrLengthNode);

            if (valueOffset + attrLength > pathAttributesEnd || !isValidPathAttributeLength(attrTypeCode, attrLength)) {
                const error =
                    valueOffset + attrLength > pathAttributesEnd
                        ? 'Path attribute value exceeds its section'
                        : `Invalid attribute length ${attrLength}`;
                addLeafNode(attrNode, 'Malformed Attribute Value', valueOffset, attrValueEnd - valueOffset, error);
                curOffset = attrValueEnd;
                continue;
            }

            // Parse attribute value based on type
            switch (attrTypeCode) {
                case BgpConst.BGP_PATH_ATTR.ORIGIN: {
                    const origin = buffer[valueOffset];
                    const originName = getBgpOriginType(origin);
                    const valueNode = {
                        name: 'Value',
                        offset: valueOffset,
                        length: attrLength,
                        value: `${origin} (${originName})`,
                        children: []
                    };
                    attrNode.children.push(valueNode);
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.AS_PATH:
                case BgpConst.BGP_PATH_ATTR.AS4_PATH: {
                    addAsPathNode(buffer, attrNode, valueOffset, attrValueEnd, attrTypeCode);
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.NEXT_HOP: {
                    const nextHop = `${buffer[valueOffset]}.${buffer[valueOffset + 1]}.${buffer[valueOffset + 2]}.${buffer[valueOffset + 3]}`;
                    const valueNode = {
                        name: 'Next Hop',
                        offset: valueOffset,
                        length: attrLength,
                        value: nextHop,
                        children: []
                    };
                    attrNode.children.push(valueNode);
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.MED: {
                    const med = buffer.readUInt32BE(valueOffset);
                    const valueNode = {
                        name: 'MED',
                        offset: valueOffset,
                        length: attrLength,
                        value: med,
                        children: []
                    };
                    attrNode.children.push(valueNode);
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.LOCAL_PREF: {
                    const localPref = buffer.readUInt32BE(valueOffset);
                    const valueNode = {
                        name: 'Local Preference',
                        offset: valueOffset,
                        length: attrLength,
                        value: localPref,
                        children: []
                    };
                    attrNode.children.push(valueNode);
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.ATOMIC_AGGREGATE: {
                    const valueNode = {
                        name: 'Atomic Aggregate',
                        offset: valueOffset,
                        length: attrLength,
                        value: 'Present',
                        children: []
                    };
                    attrNode.children.push(valueNode);
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.AGGREGATOR: {
                    addAggregatorNode(buffer, attrNode, valueOffset, attrLength, 'Aggregator');
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.COMMUNITY: {
                    addCommunitiesNode(buffer, attrNode, valueOffset, attrValueEnd);
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.EXTENDED_COMMUNITIES: {
                    addExtendedCommunitiesNode(buffer, attrNode, valueOffset, attrValueEnd);
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.ORIGINATOR_ID: {
                    const originatorId = ipv4BufferToString(
                        buffer.subarray(valueOffset, valueOffset + U32_BYTES),
                        BgpConst.IP_HOST_LEN
                    );
                    attrNode.children.push(createTreeNode('Originator ID', valueOffset, attrLength, originatorId, []));
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.CLUSTER_LIST: {
                    const clusterListNode = createTreeNode('Cluster List', valueOffset, attrLength, '', []);
                    attrNode.children.push(clusterListNode);
                    const clusters = [];
                    let clusterOffset = valueOffset;
                    let clusterIndex = 0;
                    while (clusterOffset + U32_BYTES <= attrValueEnd) {
                        const clusterId = ipv4BufferToString(
                            buffer.subarray(clusterOffset, clusterOffset + U32_BYTES),
                            BgpConst.IP_HOST_LEN
                        );
                        clusters.push(clusterId);
                        addLeafNode(
                            clusterListNode,
                            `Cluster ID ${clusterIndex + 1}`,
                            clusterOffset,
                            U32_BYTES,
                            clusterId
                        );
                        clusterOffset += U32_BYTES;
                        clusterIndex += 1;
                    }
                    clusterListNode.value = clusters.join(', ');
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.AS4_AGGREGATOR: {
                    addAggregatorNode(buffer, attrNode, valueOffset, attrLength, 'AS4 Aggregator');
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.MP_REACH_NLRI: {
                    const mpReachNode = {
                        name: 'MP_REACH_NLRI',
                        offset: valueOffset,
                        length: attrLength,
                        value: '',
                        children: []
                    };
                    attrNode.children.push(mpReachNode);

                    // Parse AFI
                    const afi = buffer.readUInt16BE(valueOffset);
                    const afiNode = {
                        name: 'AFI',
                        offset: valueOffset,
                        length: U16_BYTES,
                        value: `${afi} (${getBgpAfiName(afi)})`,
                        children: []
                    };
                    mpReachNode.children.push(afiNode);

                    // Parse SAFI
                    const safi = buffer[valueOffset + U16_BYTES];
                    const safiNode = {
                        name: 'SAFI',
                        offset: valueOffset + U16_BYTES,
                        length: 1,
                        value: `${safi} (${getBgpSafiName(safi)})`,
                        children: []
                    };
                    mpReachNode.children.push(safiNode);

                    // Next Hop Length
                    const nextHopLength = buffer[valueOffset + AFI_SAFI_BYTES];
                    const lengthNode = {
                        name: 'Next Hop Length',
                        offset: valueOffset + AFI_SAFI_BYTES,
                        length: 1,
                        value: nextHopLength,
                        children: []
                    };
                    mpReachNode.children.push(lengthNode);

                    const nextHopOffset = valueOffset + AFI_SAFI_BYTES + 1;
                    const nextHopEnd = Math.min(nextHopOffset + nextHopLength, attrValueEnd);
                    const nextHop = formatNextHop(buffer, nextHopOffset, nextHopEnd - nextHopOffset, afi, safi);
                    addLeafNode(mpReachNode, 'Next Hop', nextHopOffset, nextHopEnd - nextHopOffset, nextHop);

                    const reservedOffset = nextHopEnd;
                    if (reservedOffset < attrValueEnd) {
                        addLeafNode(mpReachNode, 'Reserved', reservedOffset, 1, buffer[reservedOffset]);
                    }

                    const nlriOffset = reservedOffset + 1;
                    if (nlriOffset < attrValueEnd) {
                        if (isSimpleIpNlri(afi, safi)) {
                            addSimpleNlriNodes(mpReachNode, buffer, nlriOffset, attrValueEnd, afi, 'NLRI');
                        } else {
                            addParsedNlriNodes(mpReachNode, buffer, nlriOffset, attrValueEnd, afi, safi, 'NLRI Data');
                        }
                    }
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.MP_UNREACH_NLRI: {
                    const mpUnreachNode = {
                        name: 'MP_UNREACH_NLRI',
                        offset: valueOffset,
                        length: attrLength,
                        value: '',
                        children: []
                    };
                    attrNode.children.push(mpUnreachNode);

                    // Parse AFI
                    const afi = buffer.readUInt16BE(valueOffset);
                    const afiNode = {
                        name: 'AFI',
                        offset: valueOffset,
                        length: U16_BYTES,
                        value: `${afi} (${getBgpAfiName(afi)})`,
                        children: []
                    };
                    mpUnreachNode.children.push(afiNode);

                    // Parse SAFI
                    const safi = buffer[valueOffset + U16_BYTES];
                    const safiNode = {
                        name: 'SAFI',
                        offset: valueOffset + U16_BYTES,
                        length: 1,
                        value: `${safi} (${getBgpSafiName(safi)})`,
                        children: []
                    };
                    mpUnreachNode.children.push(safiNode);

                    if (attrLength > AFI_SAFI_BYTES) {
                        const withdrawnOffset = valueOffset + AFI_SAFI_BYTES;
                        if (isSimpleIpNlri(afi, safi)) {
                            addSimpleNlriNodes(
                                mpUnreachNode,
                                buffer,
                                withdrawnOffset,
                                attrValueEnd,
                                afi,
                                'Withdrawn Routes'
                            );
                        } else {
                            addParsedNlriNodes(
                                mpUnreachNode,
                                buffer,
                                withdrawnOffset,
                                attrValueEnd,
                                afi,
                                safi,
                                'Withdrawn Routes Data',
                                true
                            );
                        }
                    }
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.PMSI_TUNNEL: {
                    addPmsiTunnelNode(buffer, attrNode, valueOffset, attrValueEnd);
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.TUNNEL_ENCAPSULATION: {
                    addTunnelEncapsulationNode(buffer, attrNode, valueOffset, attrValueEnd);
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.PATH_OTC: {
                    if (attrValueEnd - valueOffset >= U32_BYTES) {
                        const otc = buffer.readUInt32BE(valueOffset);
                        addLeafNode(attrNode, 'Only-To-Customer AS', valueOffset, U32_BYTES, otc);
                    } else {
                        addLeafNode(
                            attrNode,
                            'Only-To-Customer AS',
                            valueOffset,
                            attrValueEnd - valueOffset,
                            'Truncated'
                        );
                    }
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.BGP_LS: {
                    const { tlvs, errors } = parseBgpLsAttribute(buffer.subarray(valueOffset, attrValueEnd));
                    const end = addBgpLsTlvs(attrNode, tlvs, valueOffset);
                    if (end < attrValueEnd)
                        addLeafNode(attrNode, 'Malformed BGP-LS TLV', end, attrValueEnd - end, errors.at(-1));
                    break;
                }
                case BgpConst.BGP_PATH_ATTR.PREFIX_SID: {
                    addPrefixSidAttributeNode(buffer, attrNode, valueOffset, attrLength);
                    break;
                }
                default: {
                    const valueNode = {
                        name: 'Value',
                        offset: valueOffset,
                        length: attrLength,
                        value: buffer.subarray(valueOffset, valueOffset + attrLength).toString('hex'),
                        children: []
                    };
                    attrNode.children.push(valueNode);
                }
            }

            curOffset += headerLength + attrLength;
        }
    }

    // NLRI (Network Layer Reachability Information)
    const nlriLength = messageEndOffset - curOffset;
    if (nlriLength > 0) {
        const nlriNode = {
            name: 'NLRI',
            offset: curOffset,
            length: nlriLength,
            value: '',
            children: []
        };
        parentNode.children.push(nlriNode);

        let routeIndex = 0;
        while (curOffset < messageEndOffset) {
            const prefixLength = buffer[curOffset];
            const prefixBytes = Math.ceil(prefixLength / OCTET_BITS);

            const prefixNode = {
                name: `Route ${routeIndex + 1}`,
                offset: curOffset,
                length: 1 + prefixBytes,
                value: '',
                children: []
            };
            nlriNode.children.push(prefixNode);

            // Prefix Length
            const prefixLengthNode = {
                name: 'Prefix Length',
                offset: curOffset,
                length: 1,
                value: prefixLength,
                children: []
            };
            prefixNode.children.push(prefixLengthNode);
            curOffset += 1;

            // Prefix
            if (prefixBytes > 0) {
                const prefixBuffer = buffer.subarray(curOffset, curOffset + prefixBytes);
                const prefix = ipv4BufferToString(prefixBuffer, prefixLength);

                const prefixValueNode = {
                    name: 'Prefix',
                    offset: curOffset,
                    length: prefixBytes,
                    value: prefix,
                    children: []
                };
                prefixNode.children.push(prefixValueNode);
                curOffset += prefixBytes;

                prefixNode.value = `${prefixLength} bits: ${prefix}`;
            } else {
                prefixNode.value = `${prefixLength} bits: 0.0.0.0`;
            }

            routeIndex++;
        }
    }

    return curOffset;
}

/**
 * Parse BGP NOTIFICATION message into a tree structure
 * @param {Buffer} buffer - Raw BGP packet buffer
 * @param {Object} parentNode - Parent tree node to attach the parsing results
 * @returns {number} The new offset after parsing the message
 */
function parseNotificationMessageTree(buffer, curOffset, parentNode, messageEndOffset) {
    // Error Code
    const errorCode = buffer[curOffset];
    const errorCodeNode = {
        name: 'Error Code',
        offset: curOffset,
        length: 1,
        value: errorCode,
        children: []
    };
    parentNode.children.push(errorCodeNode);
    curOffset += 1;

    // Error Subcode
    const errorSubcode = buffer[curOffset];
    const errorSubcodeNode = {
        name: 'Error Subcode',
        offset: curOffset,
        length: 1,
        value: `${errorSubcode} (${getBgpNotificationErrorName(errorCode, errorSubcode)})`,
        children: []
    };
    parentNode.children.push(errorSubcodeNode);
    curOffset += 1;

    // Data
    const dataLength = messageEndOffset - curOffset;
    if (dataLength > 0) {
        const dataNode = {
            name: 'Data',
            offset: curOffset,
            length: dataLength,
            value: buffer.subarray(curOffset, messageEndOffset).toString('hex'),
            children: []
        };
        parentNode.children.push(dataNode);
        curOffset += dataLength;
    }

    return curOffset;
}

/**
 * Parse BGP ROUTE-REFRESH message into a tree structure
 * @param {Buffer} buffer - Raw BGP packet buffer
 * @param {Object} parentNode - Parent tree node to attach the parsing results
 * @returns {number} The new offset after parsing the message
 */
function parseRouteRefreshMessageTree(buffer, curOffset, parentNode, messageEndOffset) {
    if (curOffset + ROUTE_REFRESH_BYTES > messageEndOffset) {
        parentNode.children.push(
            createTreeNode('Malformed Route Refresh', curOffset, messageEndOffset - curOffset, 'Truncated')
        );
        return messageEndOffset;
    }

    // AFI
    const afi = buffer.readUInt16BE(curOffset);
    const afiNode = {
        name: 'AFI',
        offset: curOffset,
        length: U16_BYTES,
        value: `${afi} (${getBgpAfiName(afi)})`,
        children: []
    };
    parentNode.children.push(afiNode);
    curOffset += U16_BYTES;

    // Reserved
    const reserved = buffer[curOffset];
    const reservedNode = {
        name: 'Reserved',
        offset: curOffset,
        length: 1,
        value: reserved,
        children: []
    };
    parentNode.children.push(reservedNode);
    curOffset += 1;

    // SAFI
    const safi = buffer[curOffset];
    const safiNode = {
        name: 'SAFI',
        offset: curOffset,
        length: 1,
        value: `${safi} (${getBgpSafiName(safi)})`,
        children: []
    };
    parentNode.children.push(safiNode);
    curOffset += 1;

    return curOffset;
}

module.exports = {
    parseBgpPacket,
    getBgpFrameLength
};

parseBgpPacket.getFrameLength = getBgpFrameLength;
