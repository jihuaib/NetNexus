const BmpConst = require('../const/bmpConst');
const BgpConst = require('../const/bgpConst');
const { ipv4BufferToString, ipv6BufferToString } = require('../utils/ipUtils');
const { rdBufferToString } = require('../utils/bgp/bgpEncoding');
const {
    getBmpMessageTypeName,
    getBmpPeerTypeName,
    getBmpPeerDownReasonName,
    getBmpTlvName
} = require('../utils/bmp/bmpPacketParser');
const { getBgpAfiName, getBgpSafiName, getBgpAddPathTypeName } = require('../utils/bgp/bgpUtils');
const { parseBgpPacket } = require('./bgpPacketParser');
const { U16_BYTES, U32_BYTES } = require('./wireFields');
const { CAPABILITY_HEADER_BYTES, ADD_PATH_TUPLE_BYTES } = require('../utils/bgp/bgpWire');
const {
    COMMON_HEADER,
    PEER_ADDRESS_BYTES,
    PEER_HEADER_BYTES,
    TLV_HEADER_BYTES,
    TLV_ENTERPRISE_FLAG,
    TLV_GROUP_FLAG,
    TLV_TYPE_MASK,
    TLV_INDEX_MASK,
    parseBmpPeerUpTlvs,
    isBmpTlvIndexed
} = require('../utils/bmp/bmpUtils');

const IPV4_PADDING_BYTES = PEER_ADDRESS_BYTES - BgpConst.IP_HOST_BYTE_LEN;
const PEER_UP_FIXED_BYTES = PEER_ADDRESS_BYTES + U16_BYTES + U16_BYTES;
const AFI_SAFI_BYTES = U16_BYTES + 1;

function createTreeNode(name, offset, length, value = '', children = []) {
    return {
        name,
        offset,
        length,
        value,
        children
    };
}

function getBmpFrameLength(buffer, offset = 0, endOffset = buffer.length) {
    if (!Buffer.isBuffer(buffer) || offset < 0 || offset >= endOffset) {
        return {
            validStart: false,
            complete: false
        };
    }

    if (offset + BmpConst.BMP_HEADER_LENGTH > endOffset) {
        return {
            validStart: false,
            complete: false
        };
    }

    if (buffer[offset] !== BmpConst.BMP_VERSION.V4) {
        return {
            validStart: false,
            complete: false
        };
    }

    const length = buffer.readUInt32BE(offset + COMMON_HEADER.LENGTH);
    if (length < BmpConst.BMP_HEADER_LENGTH) {
        return {
            validStart: true,
            complete: false,
            error: `Invalid BMP length ${length}`
        };
    }

    return {
        validStart: true,
        complete: offset + length <= endOffset,
        length
    };
}

function addLeafNode(parent, name, offset, length, value = '') {
    const node = createTreeNode(name, offset, length, value);
    parent.children.push(node);
    return node;
}

function formatHex(buffer, start, end) {
    return buffer.subarray(start, end).toString('hex');
}

function addPeerHeaderNode(buffer, parent, offset, endOffset) {
    if (offset + PEER_HEADER_BYTES > endOffset) {
        parent.children.push(createTreeNode('Malformed Per-Peer Header', offset, endOffset - offset, 'Truncated'));
        return { offset: endOffset, peer: null };
    }

    const peerNode = createTreeNode('Per-Peer Header', offset, PEER_HEADER_BYTES, '', []);
    parent.children.push(peerNode);

    let position = offset;
    const peerType = buffer[position];
    addLeafNode(peerNode, 'Peer Type', position, 1, `${peerType} (${getBmpPeerTypeName(peerType)})`);
    position += 1;

    const peerFlags = buffer[position];
    addLeafNode(peerNode, 'Peer Flags', position, 1, `0x${peerFlags.toString(16).padStart(2, '0')}`);
    position += 1;

    const peerRd = rdBufferToString(buffer.subarray(position, position + BgpConst.BGP_RD_LEN));
    addLeafNode(peerNode, 'Peer Distinguisher', position, BgpConst.BGP_RD_LEN, peerRd);
    position += BgpConst.BGP_RD_LEN;

    let peerAddress;
    if (peerType === BmpConst.BMP_PEER_TYPE.LOCAL_RIB) {
        peerAddress = '0.0.0.0';
        addLeafNode(peerNode, 'Peer Address', position, PEER_ADDRESS_BYTES, peerAddress);
        position += PEER_ADDRESS_BYTES;
    } else if ((peerFlags & BmpConst.BMP_SESSION_FLAGS.IPV6) !== 0) {
        peerAddress = ipv6BufferToString(
            buffer.subarray(position, position + PEER_ADDRESS_BYTES),
            BgpConst.IPV6_HOST_LEN
        );
        addLeafNode(peerNode, 'Peer Address', position, PEER_ADDRESS_BYTES, peerAddress);
        position += PEER_ADDRESS_BYTES;
    } else {
        addLeafNode(
            peerNode,
            'IPv4 Address Padding',
            position,
            IPV4_PADDING_BYTES,
            formatHex(buffer, position, position + IPV4_PADDING_BYTES)
        );
        position += IPV4_PADDING_BYTES;
        peerAddress = ipv4BufferToString(
            buffer.subarray(position, position + BgpConst.IP_HOST_BYTE_LEN),
            BgpConst.IP_HOST_LEN
        );
        addLeafNode(peerNode, 'Peer Address', position, BgpConst.IP_HOST_BYTE_LEN, peerAddress);
        position += BgpConst.IP_HOST_BYTE_LEN;
    }

    const peerAs = buffer.readUInt32BE(position);
    addLeafNode(peerNode, 'Peer AS', position, U32_BYTES, peerAs);
    position += U32_BYTES;

    const peerRouterId = ipv4BufferToString(buffer.subarray(position, position + U32_BYTES), BgpConst.IP_HOST_LEN);
    addLeafNode(peerNode, 'Peer BGP ID', position, U32_BYTES, peerRouterId);
    position += U32_BYTES;

    const timestamp = buffer.readUInt32BE(position);
    addLeafNode(peerNode, 'Timestamp Seconds', position, U32_BYTES, timestamp);
    position += U32_BYTES;

    const timestampMs = buffer.readUInt32BE(position);
    addLeafNode(peerNode, 'Timestamp Microseconds', position, U32_BYTES, timestampMs);
    position += U32_BYTES;

    peerNode.value = `${getBmpPeerTypeName(peerType)} ${peerAddress} AS${peerAs} RD=${peerRd}`;
    return {
        offset: position,
        peer: {
            peerType,
            peerFlags,
            peerRd,
            peerAddress,
            peerAs,
            peerRouterId,
            timestamp,
            timestampMs
        }
    };
}

function addBgpPacketNode(buffer, parent, offset, endOffset, name) {
    if (offset + BgpConst.BGP_HEAD_LEN > endOffset) {
        parent.children.push(createTreeNode(name, offset, endOffset - offset, 'Truncated BGP header'));
        return endOffset;
    }

    const length = buffer.readUInt16BE(offset + BgpConst.BGP_MARKER_LEN);
    if (length < BgpConst.BGP_HEAD_LEN) {
        parent.children.push(createTreeNode(name, offset, endOffset - offset, `Invalid BGP length ${length}`));
        return endOffset;
    }
    const boundedLength = Math.min(length, endOffset - offset);
    const wrapper = createTreeNode(name, offset, boundedLength, '', []);
    parent.children.push(wrapper);
    const result = parseBgpPacket(buffer.subarray(0, endOffset), wrapper, offset);
    if (!result.valid) {
        wrapper.value = result.error;
    }
    return offset + boundedLength;
}

function addStatsNodes(buffer, parent, valueOffset, valueEnd) {
    if (valueOffset + U32_BYTES > valueEnd) {
        parent.children.push(createTreeNode('Stats', valueOffset, valueEnd - valueOffset, 'Truncated stats count'));
        return;
    }

    const statsNode = createTreeNode('Stats', valueOffset, valueEnd - valueOffset, '', []);
    parent.children.push(statsNode);
    let position = valueOffset;
    const count = buffer.readUInt32BE(position);
    addLeafNode(statsNode, 'Count', position, U32_BYTES, count);
    position += U32_BYTES;

    for (let i = 0; i < count && position < valueEnd; i++) {
        const statOffset = position;
        if (position + TLV_HEADER_BYTES > valueEnd) {
            statsNode.children.push(
                createTreeNode(`Statistic ${i + 1}`, statOffset, valueEnd - statOffset, 'Truncated')
            );
            break;
        }
        const type = buffer.readUInt16BE(position);
        const length = buffer.readUInt16BE(position + U16_BYTES);
        const statNode = createTreeNode(
            `Statistic ${i + 1}`,
            statOffset,
            Math.min(TLV_HEADER_BYTES + length, valueEnd - statOffset),
            '',
            []
        );
        statsNode.children.push(statNode);
        addLeafNode(
            statNode,
            'Type',
            position,
            U16_BYTES,
            `${type} (${BmpConst.BMP_STATS_TYPE_NAME[type] || `Unknown (${type})`})`
        );
        position += U16_BYTES;
        addLeafNode(statNode, 'Length', position, U16_BYTES, length);
        position += U16_BYTES;
        const statValueEnd = Math.min(position + length, valueEnd);
        addLeafNode(statNode, 'Value', position, statValueEnd - position, formatHex(buffer, position, statValueEnd));
        position += length;
    }
}

function addStatelessParsingNodes(buffer, parent, valueOffset, valueEnd) {
    let position = valueOffset;
    let index = 0;
    while (position + CAPABILITY_HEADER_BYTES <= valueEnd) {
        const capOffset = position;
        const code = buffer[position];
        const length = buffer[position + 1];
        position += CAPABILITY_HEADER_BYTES;
        const capEnd = Math.min(position + length, valueEnd);
        const capNode = createTreeNode(`Capability ${index + 1}`, capOffset, capEnd - capOffset, `code=${code}`, []);
        parent.children.push(capNode);
        addLeafNode(capNode, 'Code', capOffset, 1, code);
        addLeafNode(capNode, 'Length', capOffset + 1, 1, length);

        if (code === BgpConst.BGP_OPEN_CAP_CODE.ADD_PATH) {
            let tupleOffset = position;
            let tupleIndex = 0;
            while (tupleOffset + ADD_PATH_TUPLE_BYTES <= capEnd) {
                const afi = buffer.readUInt16BE(tupleOffset);
                const safi = buffer[tupleOffset + U16_BYTES];
                const mode = buffer[tupleOffset + AFI_SAFI_BYTES];
                const tupleNode = createTreeNode(
                    `ADD-PATH Tuple ${tupleIndex + 1}`,
                    tupleOffset,
                    ADD_PATH_TUPLE_BYTES,
                    `${getBgpAfiName(afi)}/${getBgpSafiName(safi)} ${getBgpAddPathTypeName(mode)}`,
                    []
                );
                capNode.children.push(tupleNode);
                addLeafNode(tupleNode, 'AFI', tupleOffset, U16_BYTES, `${afi} (${getBgpAfiName(afi)})`);
                addLeafNode(tupleNode, 'SAFI', tupleOffset + U16_BYTES, 1, `${safi} (${getBgpSafiName(safi)})`);
                addLeafNode(
                    tupleNode,
                    'Send/Receive',
                    tupleOffset + AFI_SAFI_BYTES,
                    1,
                    `${mode} (${getBgpAddPathTypeName(mode)})`
                );
                tupleOffset += ADD_PATH_TUPLE_BYTES;
                tupleIndex += 1;
            }
        } else {
            addLeafNode(capNode, 'Value', position, capEnd - position, formatHex(buffer, position, capEnd));
        }
        position += length;
        index += 1;
    }
}

function addPathMarkingNode(buffer, parent, valueOffset, valueEnd) {
    if (valueOffset + U32_BYTES > valueEnd) {
        parent.children.push(createTreeNode('Path Marking', valueOffset, valueEnd - valueOffset, 'Truncated status'));
        return;
    }

    const status = buffer.readUInt32BE(valueOffset) >>> 0;
    addLeafNode(parent, 'Path Status', valueOffset, U32_BYTES, `0x${status.toString(16).padStart(8, '0')}`);
    if (valueOffset + U32_BYTES + U16_BYTES <= valueEnd) {
        const reason = buffer.readUInt16BE(valueOffset + U32_BYTES);
        addLeafNode(
            parent,
            'Path Status Reason',
            valueOffset + U32_BYTES,
            U16_BYTES,
            `${reason} (${BmpConst.BMP_PATH_STATUS_REASON_NAME[reason] || `Unknown (${reason})`})`
        );
    }
}

function addTlvNodes(buffer, parent, offset, endOffset, context, options = {}) {
    const tlvsNode = createTreeNode('TLVs', offset, Math.max(0, endOffset - offset), '', []);
    parent.children.push(tlvsNode);

    let position = offset;
    let tlvIndex = 0;
    while (position < endOffset) {
        const tlvStart = position;
        if (position + TLV_HEADER_BYTES > endOffset) {
            tlvsNode.children.push(createTreeNode('Malformed TLV', tlvStart, endOffset - tlvStart, 'Truncated header'));
            break;
        }

        const rawType = buffer.readUInt16BE(position);
        const indexed = isBmpTlvIndexed(rawType, options);
        const enterprise = (rawType & TLV_ENTERPRISE_FLAG) !== 0;
        const type = rawType & TLV_TYPE_MASK;
        position += U16_BYTES;
        const length = buffer.readUInt16BE(position);
        position += U16_BYTES;

        let rawIndex = null;
        if (indexed) {
            if (position + U16_BYTES > endOffset) {
                tlvsNode.children.push(
                    createTreeNode('Malformed Indexed TLV', tlvStart, endOffset - tlvStart, 'Truncated index')
                );
                break;
            }
            rawIndex = buffer.readUInt16BE(position);
            position += U16_BYTES;
        }

        const rawValueOffset = position;
        const rawValueEnd = Math.min(position + length, endOffset);
        let valueOffset = rawValueOffset;
        let enterpriseNumber = null;
        if (enterprise && rawValueEnd - rawValueOffset >= U32_BYTES) {
            enterpriseNumber = buffer.readUInt32BE(rawValueOffset);
            valueOffset += U32_BYTES;
        }

        const tlvNode = createTreeNode(
            `TLV ${tlvIndex + 1}: ${getBmpTlvName(type, context, options)}`,
            tlvStart,
            rawValueEnd - tlvStart,
            '',
            []
        );
        tlvsNode.children.push(tlvNode);
        addLeafNode(tlvNode, 'Raw Type', tlvStart, U16_BYTES, `0x${rawType.toString(16).padStart(4, '0')}`);
        addLeafNode(tlvNode, 'Type', tlvStart, U16_BYTES, `${type} (${getBmpTlvName(type, context, options)})`);
        addLeafNode(tlvNode, 'Length', tlvStart + U16_BYTES, U16_BYTES, length);
        if (indexed) {
            addLeafNode(
                tlvNode,
                'Index',
                tlvStart + TLV_HEADER_BYTES,
                U16_BYTES,
                `${rawIndex & TLV_INDEX_MASK}${(rawIndex & TLV_GROUP_FLAG) !== 0 ? ' (group)' : ''}`
            );
        }
        if (enterpriseNumber !== null) {
            addLeafNode(tlvNode, 'Enterprise Number', rawValueOffset, U32_BYTES, enterpriseNumber);
        }

        const valueLength = Math.max(0, rawValueEnd - valueOffset);
        if (
            (context === 'route-monitoring' || context === 'route-mirroring') &&
            type === BmpConst.BMP_ROUTE_MONITORING_TLV_TYPE.BGP_MESSAGE
        ) {
            let bgpOffset = valueOffset;
            do {
                bgpOffset = addBgpPacketNode(buffer, tlvNode, bgpOffset, rawValueEnd, 'BGP Message');
            } while (bgpOffset < rawValueEnd);
        } else if (context === 'statistics' && type === BmpConst.BMP_STATS_REPORT_TLV_TYPE.STATS) {
            addStatsNodes(buffer, tlvNode, valueOffset, rawValueEnd);
        } else if (
            (context === 'route-monitoring' || context === 'route-mirroring') &&
            type === BmpConst.BMP_ROUTE_MONITORING_TLV_TYPE.STATELESS_PARSING
        ) {
            addStatelessParsingNodes(buffer, tlvNode, valueOffset, rawValueEnd);
        } else if (
            (context === 'route-monitoring' || context === 'route-mirroring') &&
            type === BmpConst.BMP_ROUTE_MONITORING_TLV_TYPE.PATH_MARKING
        ) {
            addPathMarkingNode(buffer, tlvNode, valueOffset, rawValueEnd);
        } else {
            addLeafNode(tlvNode, 'Value', valueOffset, valueLength, formatHex(buffer, valueOffset, rawValueEnd));
        }

        position = rawValueOffset + length;
        tlvIndex += 1;
    }

    return position;
}

function addPeerScopedTlvs(buffer, parent, offset, endOffset, context, options = {}) {
    const peerResult = addPeerHeaderNode(buffer, parent, offset, endOffset);
    if (!peerResult.peer) {
        return endOffset;
    }
    return addTlvNodes(buffer, parent, peerResult.offset, endOffset, context, options);
}

function addPeerUpNodes(buffer, parent, offset, endOffset) {
    const peerResult = addPeerHeaderNode(buffer, parent, offset, endOffset);
    if (!peerResult.peer) {
        return endOffset;
    }

    let position = peerResult.offset;
    if (position + PEER_UP_FIXED_BYTES > endOffset) {
        parent.children.push(createTreeNode('Malformed Peer Up Payload', position, endOffset - position, 'Truncated'));
        return endOffset;
    }

    if (peerResult.peer.peerType === BmpConst.BMP_PEER_TYPE.LOCAL_RIB) {
        addLeafNode(parent, 'Local Address', position, PEER_ADDRESS_BYTES, '0.0.0.0');
    } else if ((peerResult.peer.peerFlags & BmpConst.BMP_SESSION_FLAGS.IPV6) !== 0) {
        addLeafNode(
            parent,
            'Local Address',
            position,
            PEER_ADDRESS_BYTES,
            ipv6BufferToString(buffer.subarray(position, position + PEER_ADDRESS_BYTES), BgpConst.IPV6_HOST_LEN)
        );
    } else {
        addLeafNode(
            parent,
            'Local Address',
            position,
            PEER_ADDRESS_BYTES,
            ipv4BufferToString(
                buffer.subarray(position + IPV4_PADDING_BYTES, position + PEER_ADDRESS_BYTES),
                BgpConst.IP_HOST_LEN
            )
        );
    }
    position += PEER_ADDRESS_BYTES;

    addLeafNode(parent, 'Local Port', position, U16_BYTES, buffer.readUInt16BE(position));
    position += U16_BYTES;
    addLeafNode(parent, 'Remote Port', position, U16_BYTES, buffer.readUInt16BE(position));
    position += U16_BYTES;

    position = addBgpPacketNode(buffer, parent, position, endOffset, 'Sent BGP OPEN');
    position = addBgpPacketNode(buffer, parent, position, endOffset, 'Received BGP OPEN');
    const tlvs = parseBmpPeerUpTlvs(buffer.subarray(0, endOffset), position, { allowCommonIndexed: true });
    return addTlvNodes(buffer, parent, position, endOffset, 'peer-up', { commonIndexed: tlvs.commonIndexed === true });
}

function addPeerDownNodes(buffer, parent, offset, endOffset) {
    const peerResult = addPeerHeaderNode(buffer, parent, offset, endOffset);
    if (!peerResult.peer) {
        return endOffset;
    }

    let position = peerResult.offset;
    if (position >= endOffset) {
        parent.children.push(createTreeNode('Malformed Peer Down Payload', position, 0, 'Missing reason'));
        return endOffset;
    }

    const reason = buffer[position];
    addLeafNode(parent, 'Reason', position, 1, `${reason} (${getBmpPeerDownReasonName(reason)})`);
    position += 1;

    if (
        reason === BmpConst.BMP_PEER_DOWN_REASON.LOCAL_SYSTEM_CLOSED_WITH_NOTIFICATION ||
        reason === BmpConst.BMP_PEER_DOWN_REASON.REMOTE_SYSTEM_CLOSED_WITH_NOTIFICATION
    ) {
        position = addBgpPacketNode(buffer, parent, position, endOffset, 'BGP Notification');
    } else if (reason === BmpConst.BMP_PEER_DOWN_REASON.LOCAL_SYSTEM_CLOSED_NO_NOTIFICATION) {
        if (position + U16_BYTES <= endOffset) {
            addLeafNode(parent, 'FSM Event Code', position, U16_BYTES, buffer.readUInt16BE(position));
            position += U16_BYTES;
        }
    }

    return addTlvNodes(buffer, parent, position, endOffset, 'peer-down');
}

function parseBmpPacket(buffer, tree, offset = 0) {
    try {
        if (!Buffer.isBuffer(buffer) || buffer.length < offset + BmpConst.BMP_HEADER_LENGTH) {
            return {
                valid: false,
                error: 'Invalid buffer or BMP common header is truncated'
            };
        }

        const version = buffer[offset];
        const length = buffer.readUInt32BE(offset + COMMON_HEADER.LENGTH);
        const type = buffer[offset + COMMON_HEADER.TYPE];
        const endOffset = offset + length;

        const bmpNode = createTreeNode(
            'BMP Packet',
            offset,
            Math.min(length, buffer.length - offset),
            `BMPv${version} ${getBmpMessageTypeName(type)}`,
            []
        );
        tree.children.push(bmpNode);

        const commonHeader = createTreeNode('Common Header', offset, BmpConst.BMP_HEADER_LENGTH, '', []);
        bmpNode.children.push(commonHeader);
        addLeafNode(commonHeader, 'Version', offset, 1, version);
        addLeafNode(commonHeader, 'Length', offset + COMMON_HEADER.LENGTH, U32_BYTES, length);
        addLeafNode(
            commonHeader,
            'Message Type',
            offset + COMMON_HEADER.TYPE,
            1,
            `${type} (${getBmpMessageTypeName(type)})`
        );

        if (version !== BmpConst.BMP_VERSION.V4) {
            return {
                valid: false,
                error: `Unsupported BMP version ${version}; only BMPv4 draft-20 is supported`
            };
        }

        if (length < BmpConst.BMP_HEADER_LENGTH || endOffset > buffer.length) {
            return {
                valid: false,
                error: `Incomplete BMP packet: expected ${length} bytes from offset ${offset}, got ${buffer.length - offset}`
            };
        }

        const bodyOffset = offset + BmpConst.BMP_HEADER_LENGTH;
        switch (type) {
            case BmpConst.BMP_MSG_TYPE.INITIATION:
                addTlvNodes(buffer, bmpNode, bodyOffset, endOffset, 'initiation');
                break;
            case BmpConst.BMP_MSG_TYPE.TERMINATION:
                addTlvNodes(buffer, bmpNode, bodyOffset, endOffset, 'termination');
                break;
            case BmpConst.BMP_MSG_TYPE.ROUTE_MONITORING:
                addPeerScopedTlvs(buffer, bmpNode, bodyOffset, endOffset, 'route-monitoring', { indexed: true });
                break;
            case BmpConst.BMP_MSG_TYPE.ROUTE_MIRRORING:
                addPeerScopedTlvs(buffer, bmpNode, bodyOffset, endOffset, 'route-mirroring', { indexed: true });
                break;
            case BmpConst.BMP_MSG_TYPE.PEER_UP_NOTIFICATION:
                addPeerUpNodes(buffer, bmpNode, bodyOffset, endOffset);
                break;
            case BmpConst.BMP_MSG_TYPE.PEER_DOWN_NOTIFICATION:
                addPeerDownNodes(buffer, bmpNode, bodyOffset, endOffset);
                break;
            case BmpConst.BMP_MSG_TYPE.STATISTICS_REPORT:
                addPeerScopedTlvs(buffer, bmpNode, bodyOffset, endOffset, 'statistics');
                break;
            default:
                addLeafNode(
                    bmpNode,
                    'Payload',
                    bodyOffset,
                    endOffset - bodyOffset,
                    formatHex(buffer, bodyOffset, endOffset)
                );
                break;
        }

        return {
            valid: true,
            payload: null,
            nextOffset: endOffset,
            length
        };
    } catch (error) {
        return {
            valid: false,
            error: `Error parsing BMP packet tree: ${error.message}`
        };
    }
}

module.exports = {
    parseBmpPacket,
    getBmpFrameLength
};

parseBmpPacket.getFrameLength = getBmpFrameLength;
