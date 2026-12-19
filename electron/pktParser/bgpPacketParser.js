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

function readUint24BE(buffer, position) {
    return (buffer[position] << 16) | (buffer[position + 1] << 8) | buffer[position + 2];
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
    if (!marker.every(byte => byte === 0xff)) {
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
    const prefixBytes = Math.ceil(prefixLength / 8);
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
        const prefixBytes = Math.ceil(prefixLength / 8);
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
            addLeafNode(node, `MSD ${msd.type} (${msd.typeName})`, offset + index * 2, 2, msd.value);
        }
    } else if (tlv.type === 554 && tlv.endpoint) {
        const endpointLength = tlv.endpoint.includes(':') ? 16 : 4;
        const end = offset + 4 + endpointLength;
        addLeafNode(node, 'Protocol-Origin', offset, 1, tlv.protocolOrigin);
        addLeafNode(node, 'Endpoint', offset + 4, endpointLength, tlv.endpoint);
        addLeafNode(node, 'Policy Color', end, 4, tlv.color);
        addLeafNode(node, 'Originator ASN', end + 4, 4, tlv.originatorAs);
        addLeafNode(node, 'Originator Address', end + 8, tlv.length - 16 - endpointLength, tlv.originatorAddress);
        addLeafNode(node, 'Discriminator', offset + tlv.length - 4, 4, tlv.discriminator);
    } else if (tlv.type === 1252 && tlv.sidStructure) {
        const lengths = tlv.sidStructure;
        addLeafNode(node, 'Locator Block Length', offset, 1, lengths.locatorBlockLength);
        addLeafNode(node, 'Locator Node Length', offset + 1, 1, lengths.locatorNodeLength);
        addLeafNode(node, 'Function Length', offset + 2, 1, lengths.functionLength);
        addLeafNode(node, 'Argument Length', offset + 3, 1, lengths.argumentLength);
    } else if (tlv.type === 1038 && tlv.flags !== undefined) {
        addLeafNode(node, 'Flags', offset, 2, tlv.display);
    } else if (tlv.type === 1162 && tlv.metric !== undefined) {
        addLeafNode(node, 'Flags', offset, 1, tlv.flags);
        addLeafNode(node, 'Algorithm', offset + 1, 1, tlv.algorithm);
        addLeafNode(node, 'Metric', offset + 4, 4, tlv.metric);
    } else if (tlv.type === 1251 && tlv.peerBgpId) {
        addLeafNode(node, 'Flags', offset, 1, tlv.flags);
        addLeafNode(node, 'Weight', offset + 1, 1, tlv.weight);
        addLeafNode(node, 'Peer AS Number', offset + 4, 4, tlv.peerAs);
        addLeafNode(node, 'Peer BGP Identifier', offset + 8, 4, tlv.peerBgpId);
    } else if (tlv.endpointBehavior !== undefined) {
        addLeafNode(node, 'Endpoint Behavior', offset, 2, `${tlv.endpointBehavior} (${tlv.endpointBehaviorName})`);
        addLeafNode(node, 'Flags', offset + 2, 1, tlv.flags);
        addLeafNode(node, 'Algorithm', offset + 3, 1, tlv.algorithm);
        if (tlv.sid) {
            const neighborLength = tlv.type === 1107 ? 6 : tlv.type === 1108 ? 4 : 0;
            addLeafNode(node, 'Weight', offset + 4, 1, tlv.weight);
            if (neighborLength) addLeafNode(node, 'Neighbor ID', offset + 6, neighborLength, tlv.neighborId);
            addLeafNode(node, 'SID', offset + 6 + neighborLength, 16, tlv.sid);
        }
    } else addLeafNode(node, 'Value', offset, tlv.length, tlv.display ?? tlv.value);
    if (tlv.subTlvs && Number.isInteger(tlv.subTlvOffset)) addBgpLsTlvs(node, tlv.subTlvs, offset + tlv.subTlvOffset);
}

function addBgpLsTlvs(parent, tlvs, offset) {
    for (const tlv of tlvs) {
        const name = `TLV ${tlv.type} (${tlv.typeName})`;
        const value = tlv.display ?? tlv.value;
        const node = addLeafNode(parent, name, offset, 4 + tlv.length, tlv.children ? '' : value);
        addLeafNode(node, 'Type', offset, 2, tlv.type);
        addLeafNode(node, 'Length', offset + 2, 2, tlv.length);
        if (tlv.children) addBgpLsTlvs(node, tlv.children, offset + 4);
        else {
            addBgpLsValue(node, tlv, offset + 4);
            if (tlv.warning) addLeafNode(node, 'Warning', offset + 4, tlv.length, tlv.warning);
            if (tlv.error) addLeafNode(node, 'Malformed BGP-LS TLV', offset + 4, tlv.length, tlv.error);
        }
        offset += 4 + tlv.length;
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
            addLeafNode(routeNode, 'Distinguisher', routeOffset + 1, 4, route.distinguisher);
            addLeafNode(routeNode, 'Color', routeOffset + 5, 4, route.color);
            addLeafNode(routeNode, 'Endpoint', routeOffset + 9, route.nlriBits / 8 - 8, route.endpoint);
        }
        if (afi === BgpConst.BGP_AFI_TYPE.AFI_BGP_LS && route.valid && route.identifier) {
            let start = routeOffset + 4;
            if (route.vpn) {
                addLeafNode(routeNode, 'Route Distinguisher', start, BgpConst.BGP_RD_LEN, route.rd);
                start += BgpConst.BGP_RD_LEN;
            }
            addLeafNode(routeNode, 'Protocol-ID', start, 1, `${route.protocolId} (${route.protocol})`);
            addLeafNode(routeNode, 'Identifier', start + 1, 8, route.identifier);
            addBgpLsTlvs(routeNode, route.descriptors, start + 9);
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
    const label = raw24 >> 4;
    const bottom = (raw24 & 0x1) === 1;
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
        ['Locator Block Length', 0],
        ['Locator Node Length', 1],
        ['Function Length', 2],
        ['Argument Length', 3],
        ['Transposition Length', 4],
        ['Transposition Offset', 5]
    ];
    fields.forEach(([name, relativeOffset]) => {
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
        if (offset + 3 > endOffset) {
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
        const valueOffset = offset + 3;
        const subSubNode = {
            name: `Sub-Sub-TLV ${type} (${bgpAddressFamily.getSrv6ServiceDataSubSubTlvTypeName(type)})`,
            offset,
            length: Math.min(3 + length, endOffset - offset),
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
                    length: 2,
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

        if (type === 1) {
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

    if (length < 21) {
        sidInfoNode.value = 'Malformed: length must be at least 21';
        return;
    }

    const sid = ipv6BufferToString(buffer.subarray(offset + 1, offset + 17), BgpConst.IPV6_HOST_LEN);
    const flags = buffer[offset + 17];
    const behavior = buffer.readUInt16BE(offset + 18);
    const reserved2 = buffer[offset + 20];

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
            length: 16,
            value: sid,
            children: []
        },
        {
            name: 'Flags',
            offset: offset + 17,
            length: 1,
            value: `0x${flags.toString(16).padStart(2, '0')}`,
            children: []
        },
        {
            name: 'Endpoint Behavior',
            offset: offset + 18,
            length: 2,
            value: `${behavior} (${bgpAddressFamily.getSrv6EndpointBehaviorName(behavior)})`,
            children: []
        },
        {
            name: 'Reserved',
            offset: offset + 20,
            length: 1,
            value: reserved2,
            children: []
        }
    );

    addSrv6ServiceDataSubSubTlvs(buffer, sidInfoNode, offset + 21, offset + length);
}

function addSrv6ServiceTlvDetails(buffer, prefixSidNode, tlvNode, type, valueOffset, length) {
    const serviceName = type === 5 ? 'SRv6 L3' : type === 6 ? 'SRv6 L2' : type === 4 ? 'SRv6 VPN' : 'SRv6';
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
        if (offset + 3 > endOffset) {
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
        const subValueOffset = offset + 3;
        const subNode = {
            name: `Sub-TLV ${subType} (${bgpAddressFamily.getSrv6ServiceSubTlvTypeName(subType)})`,
            offset,
            length: Math.min(3 + subLength, endOffset - offset),
            value: '',
            children: []
        };
        tlvNode.children.push(subNode);

        if (subValueOffset + subLength > endOffset) {
            subNode.value = 'Malformed: length exceeds service TLV';
            break;
        }

        if (subType === 1) {
            addSrv6SidInformationNode(buffer, subNode, subValueOffset, subLength);
            if (subLength >= 20) {
                const sid = ipv6BufferToString(
                    buffer.subarray(subValueOffset + 1, subValueOffset + 17),
                    BgpConst.IPV6_HOST_LEN
                );
                const behavior = buffer.readUInt16BE(subValueOffset + 18);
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
    if (type === 1) {
        if (length >= 1) {
            tlvNode.children.push({
                name: 'Reserved',
                offset: valueOffset,
                length: 1,
                value: buffer[valueOffset],
                children: []
            });
        }
        if (length >= 3) {
            tlvNode.children.push({
                name: 'Flags',
                offset: valueOffset + 1,
                length: 2,
                value: `0x${buffer
                    .readUInt16BE(valueOffset + 1)
                    .toString(16)
                    .padStart(4, '0')}`,
                children: []
            });
        }
        if (length >= 7) {
            const labelIndex = buffer.readUInt32BE(valueOffset + 3);
            tlvNode.children.push({
                name: 'Label Index',
                offset: valueOffset + 3,
                length: 4,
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

    if (type === 3) {
        if (length >= 2) {
            tlvNode.children.push({
                name: 'Flags',
                offset: valueOffset,
                length: 2,
                value: `0x${buffer.readUInt16BE(valueOffset).toString(16).padStart(4, '0')}`,
                children: []
            });
        }

        const ranges = [];
        let rangeOffset = valueOffset + 2;
        let rangeIndex = 1;
        while (rangeOffset + 6 <= valueOffset + length) {
            const start = readUint24BE(buffer, rangeOffset);
            const range = readUint24BE(buffer, rangeOffset + 3);
            ranges.push(`${start}+${range}`);
            tlvNode.children.push({
                name: `SRGB Range ${rangeIndex}`,
                offset: rangeOffset,
                length: 6,
                value: `${start}+${range}`,
                children: [
                    {
                        name: 'Start Label',
                        offset: rangeOffset,
                        length: 3,
                        value: start,
                        children: []
                    },
                    {
                        name: 'Range Size',
                        offset: rangeOffset + 3,
                        length: 3,
                        value: range,
                        children: []
                    }
                ]
            });
            rangeOffset += 6;
            rangeIndex += 1;
        }
        tlvNode.value = ranges.length > 0 ? `SRGB ${ranges.join(',')}` : 'SRGB';
        if (ranges.length > 0) {
            prefixSidNode.value = prefixSidNode.value
                ? `${prefixSidNode.value}, SRGB ${ranges.join(',')}`
                : `SRGB ${ranges.join(',')}`;
        }
    }

    if (type === 4 || type === 5 || type === 6 || type === 7) {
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
        if (tlvOffset + 3 > attrEnd) {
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
        const valueOffsetForTlv = tlvOffset + 3;
        const tlvEnd = valueOffsetForTlv + length;
        const tlvNode = {
            name: `TLV ${type} (${bgpAddressFamily.getBgpPrefixSidTlvTypeName(type)})`,
            offset: tlvOffset,
            length: Math.min(3 + length, attrEnd - tlvOffset),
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
                    length: 2,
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
        if (!marker.every(byte => byte === 0xff)) {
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
            length: 2,
            value: length,
            children: []
        };
        headerNode.children.push(lengthNode);
        curOffset += 2;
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
        length: 2,
        value: asn,
        children: []
    };
    parentNode.children.push(asnNode);
    curOffset += 2;

    // 保持时间
    const holdTime = buffer.readUInt16BE(curOffset);
    const holdTimeNode = {
        name: 'Hold Time',
        offset: curOffset,
        length: 2,
        value: holdTime,
        children: []
    };
    parentNode.children.push(holdTimeNode);
    curOffset += 2;

    // BGP标识符（路由器ID）
    const ipStr = ipv4BufferToString(buffer.subarray(curOffset, curOffset + 4));
    const bgpIdNode = {
        name: 'BGP Identifier (Router ID)',
        offset: curOffset,
        length: 4,
        value: ipStr,
        children: []
    };
    parentNode.children.push(bgpIdNode);
    curOffset += 4;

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
            if (curOffset + 2 > optParamsEnd) {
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
                length: paramLen + 2, // Including type and length fields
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

            curOffset += 2;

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
                    if (capOffset + 2 > capEndOffset) {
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
                        length: capLen + 2, // Including code and length fields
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

                    capOffset += 2;

                    // Capability Value
                    if (capLen > 0) {
                        let valueOffset = capOffset;

                        // Parse capability-specific data
                        switch (capCode) {
                            case BgpConst.BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS:
                                if (capLen >= 4) {
                                    const afi = buffer.readUInt16BE(valueOffset);
                                    const afiNode = {
                                        name: 'AFI',
                                        offset: valueOffset,
                                        length: 2,
                                        value: `${afi} (${getBgpAfiName(afi)})`,
                                        children: []
                                    };
                                    capabilityNode.children.push(afiNode);
                                    valueOffset += 2;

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
                                        buffer[valueOffset] >>> 7
                                    );
                                    addLeafNode(capabilityNode, 'Reserved', valueOffset, 1, buffer[valueOffset] & 0x7f);
                                }
                                break;

                            case BgpConst.BGP_OPEN_CAP_CODE.FOUR_OCTET_AS:
                                if (capLen >= 4) {
                                    const as4 = buffer.readUInt32BE(valueOffset);
                                    const as4Node = {
                                        name: '4-Octet AS Number',
                                        offset: valueOffset,
                                        length: 4,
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
                                while (tupleOffset + 6 <= tupleEnd) {
                                    const afi = buffer.readUInt16BE(tupleOffset);
                                    const safi = buffer.readUInt16BE(tupleOffset + 2);
                                    const nextHopAfi = buffer.readUInt16BE(tupleOffset + 4);
                                    const tupleNode = createTreeNode(
                                        `Next Hop Tuple ${tupleIndex + 1}`,
                                        tupleOffset,
                                        6,
                                        `${getBgpAfiName(afi)}/${getBgpSafiName(safi)}/${getIpTypeName(nextHopAfi)}`,
                                        []
                                    );
                                    capabilityNode.children.push(tupleNode);
                                    addLeafNode(tupleNode, 'AFI', tupleOffset, 2, `${afi} (${getBgpAfiName(afi)})`);
                                    addLeafNode(
                                        tupleNode,
                                        'SAFI',
                                        tupleOffset + 2,
                                        2,
                                        `${safi} (${getBgpSafiName(safi)})`
                                    );
                                    addLeafNode(
                                        tupleNode,
                                        'Next Hop AFI',
                                        tupleOffset + 4,
                                        2,
                                        `${nextHopAfi} (${getIpTypeName(nextHopAfi)})`
                                    );
                                    tupleSummaries.push(tupleNode.value);
                                    tupleOffset += 6;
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
                                while (tupleOffset + 4 <= tupleEnd) {
                                    const afi = buffer.readUInt16BE(tupleOffset);
                                    const safi = buffer[tupleOffset + 2];
                                    const sendReceive = buffer[tupleOffset + 3];
                                    const tupleNode = createTreeNode(
                                        `ADD-PATH Tuple ${tupleIndex + 1}`,
                                        tupleOffset,
                                        4,
                                        `${getBgpAfiName(afi)}/${getBgpSafiName(safi)}: ${getBgpAddPathTypeName(sendReceive)}`,
                                        []
                                    );
                                    capabilityNode.children.push(tupleNode);
                                    addLeafNode(tupleNode, 'AFI', tupleOffset, 2, `${afi} (${getBgpAfiName(afi)})`);
                                    addLeafNode(
                                        tupleNode,
                                        'SAFI',
                                        tupleOffset + 2,
                                        1,
                                        `${safi} (${getBgpSafiName(safi)})`
                                    );
                                    addLeafNode(
                                        tupleNode,
                                        'Send/Receive',
                                        tupleOffset + 3,
                                        1,
                                        `${sendReceive} (${getBgpAddPathTypeName(sendReceive)})`
                                    );
                                    tupleSummaries.push(tupleNode.value);
                                    tupleOffset += 4;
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
        typeCode === BgpConst.BGP_PATH_ATTR.AS4_PATH ? 4 : undefined
    );
    let offset = valueOffset;
    const summaries = [];
    for (const { type, typeName, asNumbers } of segments) {
        const summary = `${typeName}: ${formatAsPath([{ type, asNumbers }])}`;
        const segmentNode = createTreeNode(
            `Segment ${summaries.length + 1} (${typeName})`,
            offset,
            2 + asNumbers.length * asnSize,
            summary
        );
        asPathNode.children.push(segmentNode);
        addLeafNode(segmentNode, 'Type', offset, 1, `${type} (${typeName})`);
        addLeafNode(segmentNode, 'Length', offset + 1, 1, asNumbers.length);
        offset += 2;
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
    const asnSize = attrLength - 4;
    const aggregatorNode = createTreeNode(nodeName, valueOffset, attrLength, '', []);
    attrNode.children.push(aggregatorNode);
    const aggregatorAs = asnSize === 2 ? buffer.readUInt16BE(valueOffset) : buffer.readUInt32BE(valueOffset);
    const aggregatorIpOffset = valueOffset + asnSize;
    const aggregatorIp = ipv4BufferToString(
        buffer.subarray(aggregatorIpOffset, aggregatorIpOffset + 4),
        BgpConst.IP_HOST_LEN
    );

    addLeafNode(aggregatorNode, 'AS', valueOffset, asnSize, aggregatorAs);
    addLeafNode(aggregatorNode, 'IP', aggregatorIpOffset, 4, aggregatorIp);
    aggregatorNode.value = `AS: ${aggregatorAs}, IP: ${aggregatorIp}`;
}

function addCommunitiesNode(buffer, attrNode, valueOffset, attrValueEnd) {
    const communitiesNode = createTreeNode('Communities', valueOffset, attrValueEnd - valueOffset);
    attrNode.children.push(communitiesNode);
    const values = [];
    let position = valueOffset;
    while (position + 4 <= attrValueEnd) {
        const community = parseStandardCommunity(buffer.subarray(position, position + 4));
        const node = createTreeNode(`Community ${values.length + 1}`, position, 4, community.display);
        addLeafNode(node, 'High-order', position, 2, buffer.readUInt16BE(position));
        addLeafNode(node, 'Low-order', position + 2, 2, buffer.readUInt16BE(position + 2));
        if (community.name) addLeafNode(node, 'Name', position, 4, community.name);
        if (community.description) addLeafNode(node, 'Description', position, 4, community.description);
        communitiesNode.children.push(node);
        values.push(community.display);
        position += 4;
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
    const metadata = {
        globalAdministrator: ['Global Administrator', 2, wideAdministrator ? 4 : 2],
        localAdministrator: ['Local Administrator', wideAdministrator ? 6 : 4, wideAdministrator ? 2 : 4],
        administratorType: ['Administrator Type', 0, 1],
        flags: ['Flags', 2, ['color', 'l2Attributes'].includes(community.kind) ? 2 : 1],
        color: ['Color', 4, 4],
        colorOnly: ['Color-Only Type (CO)', 2, 1],
        bandwidthBytesPerSecond: ['Bandwidth (bytes/s)', 4, 4],
        bandwidthBitsPerSecond: ['Bandwidth (bits/s)', 4, 4],
        trafficRateId: ['Traffic Rate ID', 2, 2],
        rateBytesPerSecond: ['Traffic Rate (bytes/s)', 4, 4],
        ratePacketsPerSecond: ['Traffic Rate (packets/s)', 4, 4],
        dscp: ['DSCP', 7, 1],
        tunnelType: ['Tunnel Type', 6, 2],
        tunnelTypeName: ['Tunnel Type Name', 6, 2],
        validationState: ['Validation State', 7, 1],
        validationStateName: ['Validation State Name', 7, 1],
        sticky: ['Sticky MAC', 2, 1],
        sequenceNumber: ['Sequence Number', 4, 4],
        singleActive: ['Single-Active', 2, 1],
        redundancyMode: ['Redundancy Mode', 2, 1],
        label: ['MPLS Label', 5, 3],
        esImport: ['ES-Import Route Target', 2, 6],
        macAddress: ["Router's MAC", 2, 6],
        controlWord: ['Control Word', 2, 2],
        primary: ['Primary', 2, 2],
        backup: ['Backup', 2, 2],
        mtu: ['MTU', 4, 2],
        leaf: ['Leaf', 2, 1]
    };
    for (const [key, value] of Object.entries(fields)) {
        const [label, start, length] = metadata[key] || [key, 0, 8];
        addLeafNode(node, label, offset + start, length, typeof value === 'boolean' ? (value ? 'Yes' : 'No') : value);
    }
    if (community.name) addLeafNode(node, 'Name', offset, 8, community.name);
    if (community.description) addLeafNode(node, 'Description', offset, 8, community.description);
    addLeafNode(node, 'Transitive', offset, 1, community.transitive ? 'Yes' : 'No');
    for (const message of [...(community.warnings || []), ...(community.errors || [])]) {
        addLeafNode(node, 'Diagnostic', offset, 8, message);
    }
}

function addExtendedCommunitiesNode(buffer, attrNode, valueOffset, attrValueEnd) {
    const extNode = createTreeNode('Extended Communities', valueOffset, attrValueEnd - valueOffset, '', []);
    attrNode.children.push(extNode);

    const communities = [];
    let commOffset = valueOffset;
    let index = 0;
    while (commOffset < attrValueEnd) {
        const commLength = Math.min(8, attrValueEnd - commOffset);
        const commBuffer = buffer.subarray(commOffset, commOffset + commLength);
        let formatted;
        let community;
        try {
            if (commLength === 8) community = parseExtendedCommunity(commBuffer);
            formatted = community ? community.formatted : `truncated(${commBuffer.toString('hex')})`;
        } catch (_error) {
            formatted = `unknown(${commBuffer.toString('hex')})`;
        }

        const commNode = createTreeNode(`Extended Community ${index + 1}`, commOffset, commLength, formatted, []);
        extNode.children.push(commNode);
        if (commLength >= 1) {
            addLeafNode(commNode, 'Type', commOffset, 1, `0x${buffer[commOffset].toString(16).padStart(2, '0')}`);
        }
        if (commLength >= 2) {
            addLeafNode(
                commNode,
                'Sub-Type',
                commOffset + 1,
                1,
                `0x${buffer[commOffset + 1].toString(16).padStart(2, '0')}`
            );
        }
        if (commLength > 2) {
            addLeafNode(
                commNode,
                'Value',
                commOffset + 2,
                commLength - 2,
                formatHex(buffer, commOffset + 2, commOffset + commLength)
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

    if (attrValueEnd - valueOffset < 5) {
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
    const rawLabel = readUint24BE(buffer, valueOffset + 2);
    const label = formatMplsLabel(rawLabel);
    const tunnelTypeName = bgpAddressFamily.getPmsiTunnelTypeName(tunnelType);

    addLeafNode(pmsiNode, 'Flags', valueOffset, 1, `0x${flags.toString(16).padStart(2, '0')}`);
    addLeafNode(pmsiNode, 'Tunnel Type', valueOffset + 1, 1, `${tunnelType} (${tunnelTypeName})`);
    addLeafNode(pmsiNode, 'MPLS Label', valueOffset + 2, 3, label);
    if (valueOffset + 5 < attrValueEnd) {
        addLeafNode(
            pmsiNode,
            'Tunnel Identifier',
            valueOffset + 5,
            attrValueEnd - valueOffset - 5,
            formatHex(buffer, valueOffset + 5, attrValueEnd)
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
        if (tlvOffset + 4 > attrValueEnd) {
            encapNode.children.push(
                createTreeNode('Malformed TLV', tlvOffset, attrValueEnd - tlvOffset, 'Truncated tunnel TLV header')
            );
            break;
        }

        const tunnelType = buffer.readUInt16BE(tlvOffset);
        const tunnelTypeName = bgpAddressFamily.getBgpTunnelTypeName(tunnelType);
        const tlvLength = buffer.readUInt16BE(tlvOffset + 2);
        const valueStart = tlvOffset + 4;
        const valueEnd = Math.min(valueStart + tlvLength, attrValueEnd);
        const tlvNode = createTreeNode(
            `Tunnel TLV ${tlvIndex + 1}`,
            tlvOffset,
            Math.min(4 + tlvLength, attrValueEnd - tlvOffset),
            tunnelTypeName,
            []
        );
        encapNode.children.push(tlvNode);
        addLeafNode(tlvNode, 'Tunnel Type', tlvOffset, 2, `${tunnelType} (${tunnelTypeName})`);
        addLeafNode(tlvNode, 'Length', tlvOffset + 2, 2, tlvLength);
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
        length: 2,
        value: withdrawnRoutesLength,
        children: []
    };
    parentNode.children.push(withdrawnRoutesLengthNode);
    curOffset += 2;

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
            const prefixBytes = Math.ceil(prefixLength / 8);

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
        length: 2,
        value: pathAttributesLength,
        children: []
    };
    parentNode.children.push(pathAttributesLengthNode);
    curOffset += 2;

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
            const attrLengthSize = extendedLength ? 2 : 1;
            const headerLength = 2 + attrLengthSize;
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
            const attrLength = extendedLength ? buffer.readUInt16BE(curOffset + 2) : buffer[curOffset + 2];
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
                offset: curOffset + 2,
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
                        buffer.subarray(valueOffset, valueOffset + 4),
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
                    while (clusterOffset + 4 <= attrValueEnd) {
                        const clusterId = ipv4BufferToString(
                            buffer.subarray(clusterOffset, clusterOffset + 4),
                            BgpConst.IP_HOST_LEN
                        );
                        clusters.push(clusterId);
                        addLeafNode(clusterListNode, `Cluster ID ${clusterIndex + 1}`, clusterOffset, 4, clusterId);
                        clusterOffset += 4;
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
                        length: 2,
                        value: `${afi} (${getBgpAfiName(afi)})`,
                        children: []
                    };
                    mpReachNode.children.push(afiNode);

                    // Parse SAFI
                    const safi = buffer[valueOffset + 2]; // +3 because of 1 reserved byte
                    const safiNode = {
                        name: 'SAFI',
                        offset: valueOffset + 2,
                        length: 1,
                        value: `${safi} (${getBgpSafiName(safi)})`,
                        children: []
                    };
                    mpReachNode.children.push(safiNode);

                    // Next Hop Length
                    const nextHopLength = buffer[valueOffset + 3];
                    const lengthNode = {
                        name: 'Next Hop Length',
                        offset: valueOffset + 3,
                        length: 1,
                        value: nextHopLength,
                        children: []
                    };
                    mpReachNode.children.push(lengthNode);

                    const nextHopOffset = valueOffset + 4;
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
                        length: 2,
                        value: `${afi} (${getBgpAfiName(afi)})`,
                        children: []
                    };
                    mpUnreachNode.children.push(afiNode);

                    // Parse SAFI
                    const safi = buffer[valueOffset + 2];
                    const safiNode = {
                        name: 'SAFI',
                        offset: valueOffset + 2,
                        length: 1,
                        value: `${safi} (${getBgpSafiName(safi)})`,
                        children: []
                    };
                    mpUnreachNode.children.push(safiNode);

                    if (attrLength > 3) {
                        const withdrawnOffset = valueOffset + 3;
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
                    if (attrValueEnd - valueOffset >= 4) {
                        const otc = buffer.readUInt32BE(valueOffset);
                        addLeafNode(attrNode, 'Only-To-Customer AS', valueOffset, 4, otc);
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
            const prefixBytes = Math.ceil(prefixLength / 8);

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
    if (curOffset + 4 > messageEndOffset) {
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
        length: 2,
        value: `${afi} (${getBgpAfiName(afi)})`,
        children: []
    };
    parentNode.children.push(afiNode);
    curOffset += 2;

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
